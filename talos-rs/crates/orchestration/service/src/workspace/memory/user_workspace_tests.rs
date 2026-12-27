use std::sync::Arc;

use talos_memory::{
    MemoryProducer, MemoryScope, OptionalField, UserWorkspaceMemoryEntry,
    UserWorkspaceMemoryEntryQuery, UserWorkspaceMemoryEntryUpdate, UserWorkspaceMemoryProducer,
    UserWorkspaceMemorySection, UserWorkspaceMemorySnapshot,
};
use talos_types::{ExpectedFileVersion, MemoryKind};

use super::UserWorkspaceMemoryService;

fn scope(root: &std::path::Path) -> MemoryScope {
    MemoryScope {
        workspace_id: "default".to_string(),
        user_id: "user-1".to_string(),
        workspace_root: root.to_path_buf(),
    }
}

fn entry(key: &str, summary: &str) -> UserWorkspaceMemoryEntry {
    UserWorkspaceMemoryEntry::builder()
        .key(key)
        .section(UserWorkspaceMemorySection::KeyKnowledge)
        .title(format!("Entry {key}"))
        .kind(MemoryKind::Fact)
        .summary(summary)
        .build()
        .expect("entry should build")
}

#[tokio::test]
async fn missing_read_returns_in_memory_template_without_creating_file() {
    let directory = tempfile::tempdir().expect("temporary directory should create");
    let service = UserWorkspaceMemoryService::new();
    let scope = scope(directory.path());

    let snapshot = service.read(&scope).await.expect("snapshot should read");

    assert!(matches!(
        &snapshot,
        UserWorkspaceMemorySnapshot::Missing { .. }
    ));
    assert_eq!(snapshot.raw_content(), "");
    assert!(snapshot.document().is_some());
    assert!(!directory.path().join("MEMORY.md").exists());
}

#[tokio::test]
async fn invalid_file_requires_versioned_replace_before_entry_crud() {
    let directory = tempfile::tempdir().expect("temporary directory should create");
    let service = UserWorkspaceMemoryService::new();
    let scope = scope(directory.path());
    talos_fs::write_file(&directory.path().join("MEMORY.md"), "legacy memory")
        .await
        .expect("legacy file should write");

    let invalid = service.read(&scope).await.expect("snapshot should read");
    assert!(matches!(
        &invalid,
        UserWorkspaceMemorySnapshot::Invalid { .. }
    ));
    service
        .upsert_entry(&scope, entry("blocked", "must not write"))
        .await
        .expect_err("entry CRUD should reject invalid documents");

    let replacement = talos_memory::UserWorkspaceMemoryDocument::template(
        UserWorkspaceMemoryProducer::new(MemoryProducer::User("user-1".to_string()), 1_784_251_800),
    )
    .expect("template should build")
    .render()
    .expect("template should render");
    let repaired = service
        .replace_document(
            &scope,
            replacement,
            ExpectedFileVersion::Match {
                version_token: invalid
                    .version_token()
                    .expect("invalid file has a revision")
                    .to_string(),
            },
        )
        .await
        .expect("replace should repair the file");
    assert!(matches!(
        repaired,
        UserWorkspaceMemorySnapshot::Valid { .. }
    ));
}

#[tokio::test]
async fn concurrent_upserts_preserve_unrelated_keys() {
    let directory = tempfile::tempdir().expect("temporary directory should create");
    let service = Arc::new(UserWorkspaceMemoryService::new());
    let scope = Arc::new(scope(directory.path()));

    let left = {
        let service = Arc::clone(&service);
        let scope = Arc::clone(&scope);
        tokio::spawn(async move {
            service
                .upsert_entry(&scope, entry("left", "left value"))
                .await
        })
    };
    let right = {
        let service = Arc::clone(&service);
        let scope = Arc::clone(&scope);
        tokio::spawn(async move {
            service
                .upsert_entry(&scope, entry("right", "right value"))
                .await
        })
    };
    left.await
        .expect("left task should join")
        .expect("left write should succeed");
    right
        .await
        .expect("right task should join")
        .expect("right write should succeed");

    let snapshot = service.read(&scope).await.expect("snapshot should read");
    let document = snapshot.document().expect("document should be valid");
    assert!(document.get_entry("left").is_some());
    assert!(document.get_entry("right").is_some());
}

#[tokio::test]
async fn stale_replace_does_not_modify_existing_file() {
    let directory = tempfile::tempdir().expect("temporary directory should create");
    let service = UserWorkspaceMemoryService::new();
    let scope = scope(directory.path());
    let first = service
        .upsert_entry(&scope, entry("first", "first value"))
        .await
        .expect("first write should succeed");
    let content = first.raw_content().to_string();

    let error = service
        .replace_document(
            &scope,
            content.clone(),
            ExpectedFileVersion::Match {
                version_token: "stale".to_string(),
            },
        )
        .await
        .expect_err("stale replace should conflict");

    assert!(error.is_code(talos_error::ErrorCode::Conflict));
    assert_eq!(
        talos_fs::read_file(&directory.path().join("MEMORY.md"))
            .await
            .expect("file should read")
            .expect("file should exist"),
        content
    );
}

#[tokio::test]
async fn typed_service_api_supports_complete_entry_crud() {
    let directory = tempfile::tempdir().expect("temporary directory should create");
    let service = UserWorkspaceMemoryService::new();
    let scope = scope(directory.path());

    service
        .create_entry(&scope, entry("memory-api", "created"))
        .await
        .expect("entry should create");
    assert_eq!(
        service
            .get_entry(&scope, "memory-api")
            .await
            .expect("entry should read")
            .expect("entry should exist")
            .summary,
        "created"
    );

    service
        .update_entry(
            &scope,
            "memory-api",
            UserWorkspaceMemoryEntryUpdate::builder()
                .summary("updated")
                .why(OptionalField::Set("durable reason".to_string()))
                .build()
                .expect("update should build"),
        )
        .await
        .expect("entry should update");
    assert_eq!(
        service
            .list_entries(
                &scope,
                UserWorkspaceMemoryEntryQuery::builder()
                    .key_prefix("memory-")
                    .build()
                    .expect("query should build"),
            )
            .await
            .expect("entries should list")
            .len(),
        1
    );

    service
        .replace_entry(&scope, entry("memory-api", "replaced"))
        .await
        .expect("entry should replace");
    assert_eq!(
        service
            .get_entry(&scope, "memory-api")
            .await
            .expect("entry should read")
            .expect("entry should exist")
            .summary,
        "replaced"
    );

    service
        .remove_entry(&scope, "memory-api")
        .await
        .expect("entry should remove");
    service
        .remove_entry(&scope, "memory-api")
        .await
        .expect("remove should be idempotent");
    assert!(service
        .get_entry(&scope, "memory-api")
        .await
        .expect("entry should read")
        .is_none());
}

#[tokio::test]
async fn service_keeps_distinct_effective_workspace_scopes_isolated() {
    let first = tempfile::tempdir().expect("first directory should create");
    let second = tempfile::tempdir().expect("second directory should create");
    let service = UserWorkspaceMemoryService::new();
    let first_scope = scope(first.path());
    let second_scope = MemoryScope {
        workspace_id: "default".to_string(),
        user_id: "user-2".to_string(),
        workspace_root: second.path().to_path_buf(),
    };

    service
        .upsert_entry(&first_scope, entry("private-fact", "first scope only"))
        .await
        .expect("entry should write");

    assert!(service
        .get_entry(&second_scope, "private-fact")
        .await
        .expect("second scope should read")
        .is_none());
    assert!(!second.path().join("MEMORY.md").exists());
}

#[tokio::test]
async fn full_memory_reports_rendered_capacity_and_allows_versioned_recovery() {
    let directory = tempfile::tempdir().unwrap();
    let service = Arc::new(UserWorkspaceMemoryService::new());
    let scope = scope(directory.path());
    let mut keep = entry("keep", "持久记录");
    keep.kind = MemoryKind::Preference;
    let base = service.create_entry(&scope, keep.clone()).await.unwrap();
    use talos_tools::{Tool, ToolContext, UserWorkspaceMemoryUpdateTool};
    let mut candidate = entry("new", "不应泄露🟢");
    candidate.kind = MemoryKind::Preference;
    candidate.section = UserWorkspaceMemorySection::InteractionGuidance;
    let input = serde_json::json!({"operation": "create_entry", "entry": candidate});
    let context = || {
        ToolContext::new("session", "user-1")
            .with_memory_scope(scope.clone())
            .with_user_workspace_memory_writer(service.clone())
    };
    let expected = base
        .document()
        .unwrap()
        .clone()
        .create_entry(
            candidate
                .clone()
                .managed_by(talos_memory::WorkspaceMemoryOrigin::Tool),
        )
        .unwrap()
        .render()
        .unwrap();
    let delta = expected.chars().count() - base.raw_content().chars().count();
    let limit = talos_types::MEMORY_FILE_MAX_CHARS;
    let padding = limit - base.raw_content().chars().count() - 2;
    let full = format!("{}\n{}\n", base.raw_content(), "月".repeat(padding));
    let revision = |snapshot: &UserWorkspaceMemorySnapshot| ExpectedFileVersion::Match {
        version_token: snapshot.version_token().unwrap().to_owned(),
    };
    let full = service
        .replace_document(&scope, full, revision(&base))
        .await
        .unwrap();
    assert_eq!(full.raw_content().chars().count(), limit);

    let error = UserWorkspaceMemoryUpdateTool
        .execute_payload(input.clone(), context())
        .await
        .unwrap_err();
    assert!(error.is_code(talos_error::ErrorCode::InvalidRequest));
    let message = error.to_string();
    assert!(
        message.contains(&format!(
            "limit {limit}, attempted {}, excess {delta}",
            limit + delta
        )),
        "{message}"
    );
    assert!(!message.contains(&candidate.summary));
    let oversized_replacement = format!("{}月\n", full.raw_content().trim_end());
    let error = service
        .replace_document(&scope, oversized_replacement, revision(&full))
        .await
        .unwrap_err();
    assert!(error
        .to_string()
        .contains(&format!("limit {limit}, attempted {}, excess 1", limit + 1)));
    let after = service.read(&scope).await.unwrap();
    assert_eq!(after.raw_content(), full.raw_content());
    assert_eq!(after.version_token(), full.version_token());

    // Explicitly shorten the authored suffix, retaining enough padding to test the exact limit.
    let shorter = format!("{}\n{}\n", base.raw_content(), "月".repeat(padding - delta));
    assert!(service
        .replace_document(&scope, shorter.clone(), revision(&base))
        .await
        .is_err());
    service
        .replace_document(&scope, shorter, revision(&after))
        .await
        .unwrap();
    let output = UserWorkspaceMemoryUpdateTool
        .execute_payload(input, context())
        .await
        .unwrap();
    assert!(!output.is_error());
    let saved = service.read(&scope).await.unwrap();
    assert_eq!(saved.raw_content().chars().count(), limit);
    assert_eq!(service.get_entry(&scope, "keep").await.unwrap(), Some(keep));
    assert_eq!(
        service.get_entry(&scope, "new").await.unwrap(),
        Some(candidate.managed_by(talos_memory::WorkspaceMemoryOrigin::Tool))
    );
}

#[path = "workspace_maintenance_tests.rs"]
mod maintenance;
