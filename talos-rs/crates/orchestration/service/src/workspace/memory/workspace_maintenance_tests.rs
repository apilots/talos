use super::*;
use talos_llm_provider::{LlmProvider, LlmProviderRouter};
use talos_memory::{
    UserWorkspaceMemoryDocument, UserWorkspaceMemoryUpdate as Update, UserWorkspaceMemoryWriter,
    WorkspaceMemoryOrigin as Origin,
};

struct NoModel;
impl LlmProviderRouter for NoModel {
    fn provider_for(
        &self,
        _: &talos_types::ModelRef,
    ) -> talos_error::TalosResult<Arc<dyn LlmProvider>> {
        panic!("rule-only maintenance should not call a model")
    }
}

async fn setup() -> (tempfile::TempDir, UserWorkspaceMemoryService, MemoryScope) {
    let root = tempfile::tempdir().unwrap();
    let history = Arc::new(
        talos_store::SqliteExecutionStore::open(&root.path().join("execution.sqlite"))
            .await
            .unwrap(),
    );
    let session = talos_store::test_fixtures::start(&history, "s1", None, 1).await;
    let scope = MemoryScope {
        workspace_id: session.workspace.workspace_id,
        user_id: session.workspace.user_id,
        workspace_root: root.path().into(),
    };
    let service =
        UserWorkspaceMemoryService::with_maintenance(Arc::default(), history, Arc::new(NoModel));
    (root, service, scope)
}

fn active(key: &str) -> UserWorkspaceMemoryEntry {
    let mut item = entry(key, "finished work");
    item.section = UserWorkspaceMemorySection::ActiveContext;
    item.status = Some("completed".into());
    item
}

fn archives(scope: &MemoryScope) -> Vec<String> {
    std::fs::read_dir(&scope.workspace_root)
        .unwrap()
        .flatten()
        .filter(|item| {
            item.file_name()
                .to_string_lossy()
                .starts_with(".memory-archive-")
        })
        .map(|item| std::fs::read_to_string(item.path()).unwrap())
        .collect()
}

#[tokio::test]
async fn workspace_cleanup_preserves_manual_permanent_and_unfinished_entries() {
    let (_root, service, scope) = setup().await;
    let mut permanent = active("keep");
    permanent.permanent = true;
    let mut ongoing = active("ongoing");
    ongoing.next = Some("follow up".into());
    let mut duplicate = entry("second", "same statement");
    duplicate.title = "Entry first".into();
    let mut legacy = active("legacy");
    legacy.summary = "private manual note".into();
    service.create_entry(&scope, legacy).await.unwrap();
    for item in [
        active("done"),
        active("edited"),
        permanent,
        ongoing,
        entry("first", "same statement"),
        duplicate,
    ] {
        service
            .apply_in_session(&scope, "s1", Update::CreateEntry { entry: item })
            .await
            .unwrap();
    }
    let snapshot = service.read(&scope).await.unwrap();
    let path = scope.workspace_root.join("MEMORY.md");
    let text = snapshot.raw_content().replace("Entry edited", "Hand edit");
    std::fs::write(&path, format!("{text}\nprivate suffix\n")).unwrap();
    service.scheduled(&scope, "s1").await.unwrap();
    let result = service.read(&scope).await.unwrap();
    let doc = result.document().unwrap();
    for key in ["legacy", "edited", "keep", "ongoing", "first"] {
        assert!(doc.get_entry(key).is_some(), "{key}");
    }
    assert!(doc.get_entry("done").is_none());
    assert!(doc.get_entry("second").is_none());
    assert!(result.raw_content().contains("private suffix"));
    assert!(!doc.prompt_view().unwrap().contains("Managed:"));
    let archived = archives(&scope);
    assert_eq!(archived.len(), 1);
    assert!(!archived[0].contains("private"));
    let archive = UserWorkspaceMemoryDocument::parse(&archived[0]).unwrap();
    assert_eq!(archive.list_entries(Default::default()).unwrap().len(), 2);
    assert!(archive.get_entry("done").unwrap().is_managed());
    assert!(archive.get_entry("second").unwrap().is_managed());
}

#[tokio::test]
async fn stale_reflection_cannot_overwrite_a_concurrent_user_edit() {
    let (_root, service, scope) = setup().await;
    let before = service
        .apply_in_session(
            &scope,
            "s1",
            Update::CreateEntry {
                entry: entry("note", "original"),
            },
        )
        .await
        .unwrap();
    let after = service
        .upsert_entry(&scope, entry("note", "hand edit"))
        .await
        .unwrap();
    let update = Update::UpsertEntry {
        entry: entry("note", "automatic rewrite"),
    };
    let error = service
        .apply_model_update(&scope, "s1", Some(before), update)
        .await
        .unwrap_err();
    assert!(error.is_code(talos_error::ErrorCode::Conflict));
    service
        .apply_model_update(
            &scope,
            "s1",
            Some(after.clone()),
            Update::RemoveEntry { key: "note".into() },
        )
        .await
        .unwrap();
    assert_eq!(
        service.read(&scope).await.unwrap().raw_content(),
        after.raw_content()
    );
}

#[tokio::test]
async fn watermark_and_both_overflow_paths_free_capacity_for_the_next_write() {
    for (origin, overflow) in [
        (Origin::Tool, false),
        (Origin::Tool, true),
        (Origin::Reflection, true),
    ] {
        let (_root, service, scope) = setup().await;
        let mut done = active("done");
        done.summary = "d".repeat(1200);
        let before = service
            .create_entry(&scope, done.managed_by(Origin::Tool))
            .await
            .unwrap();
        let limit = talos_types::MEMORY_FILE_MAX_CHARS;
        let target = if overflow { limit } else { limit * 4 / 5 - 1 };
        let padding = target - before.raw_content().chars().count() - 2;
        let full = service
            .replace_document(
                &scope,
                format!("{}\n{}\n", before.raw_content(), "x".repeat(padding)),
                ExpectedFileVersion::Match {
                    version_token: before.version_token().unwrap().into(),
                },
            )
            .await
            .unwrap();
        let update = Update::UpsertEntry {
            entry: entry("new", "new item"),
        };
        let result = service
            .apply_model_update(
                &scope,
                "s1",
                (origin == Origin::Reflection).then_some(full),
                update.clone(),
            )
            .await;
        assert_eq!(result.is_err(), overflow);
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while service.get_entry(&scope, "done").await.unwrap().is_some() {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        if overflow {
            assert!(service.get_entry(&scope, "new").await.unwrap().is_none());
            service
                .apply_model_update(
                    &scope,
                    "s1",
                    (origin == Origin::Reflection).then_some(service.read(&scope).await.unwrap()),
                    update,
                )
                .await
                .unwrap();
        }
        let saved = service.get_entry(&scope, "new").await.unwrap().unwrap();
        assert!(saved.is_managed());
        assert_eq!(archives(&scope).len(), 1);
    }
}

#[tokio::test]
async fn archive_collision_cannot_replace_user_data_or_retire_an_original() {
    let (_root, service, scope) = setup().await;
    let saved = service
        .create_entry(&scope, active("done").managed_by(Origin::Tool))
        .await
        .unwrap();
    let doc = saved.document().unwrap();
    let archive = doc
        .archive_entries(vec![doc.get_entry("done").unwrap()])
        .unwrap();
    let path = scope.workspace_root.join(format!(
        ".memory-archive-{}.md",
        crate::workspace::file::workspace_revision(&archive)
    ));
    std::fs::write(&path, "hand edit").unwrap();
    let error = service.scheduled(&scope, "s1").await.unwrap_err();
    assert!(error.is_code(talos_error::ErrorCode::Conflict));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "hand edit");
    assert_eq!(
        saved.raw_content(),
        service.read(&scope).await.unwrap().raw_content()
    );
    std::fs::remove_file(&path).unwrap();
    service.scheduled(&scope, "s1").await.unwrap();
    assert!(!path.exists(), "the cooldown prevents a hot retry");
}

#[tokio::test]
async fn concurrent_workspace_tools_keep_both_normalized_entries() {
    let (_root, service, scope) = setup().await;
    let write = |key: &str| {
        let mut item = entry(key, "summary  ");
        item.title = "  Style  ".into();
        item.apply = Some("apply  ".into());
        service.apply_in_session(&scope, "s1", Update::CreateEntry { entry: item })
    };
    let (first, second) = tokio::join!(write("one"), write("two"));
    first.unwrap();
    second.unwrap();
    for key in ["one", "two"] {
        let item = service.get_entry(&scope, key).await.unwrap().unwrap();
        assert!(item.is_managed());
        assert_eq!(item.title, "Style");
        assert_eq!(item.summary, "summary");
        assert_eq!(item.apply.as_deref(), Some("apply"));
    }
}
