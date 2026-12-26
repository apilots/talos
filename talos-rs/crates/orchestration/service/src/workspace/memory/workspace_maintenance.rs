//! Capacity recovery never retries a user mutation. Commit only the observed version.
use super::*;
use std::collections::HashMap;
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};
use talos_llm_provider::LlmProviderRouter;
use talos_memory::{UserWorkspaceMemoryEntry as Entry, UserWorkspaceMemoryUpdate as Update};
use talos_types::{ModelUsageKind, TalosConfig, MEMORY_FILE_MAX_CHARS};

#[path = "workspace_cleanup.rs"]
mod cleanup;

pub(super) struct Maintenance {
    config: Arc<RwLock<TalosConfig>>,
    history: Arc<talos_store::SqliteExecutionStore>,
    router: Arc<dyn LlmProviderRouter>,
    recent: Mutex<HashMap<PathBuf, Instant>>,
    reviewed: super::super::ReviewedPairs,
}

impl Maintenance {
    fn reserve(&self, scope: &MemoryScope) -> bool {
        let mut recent = self.recent.lock().expect("Workspace memory cooldown");
        recent.retain(|_, time| time.elapsed() < Duration::from_secs(60));
        if recent.contains_key(&scope.workspace_root) {
            return false;
        }
        recent.insert(scope.workspace_root.clone(), Instant::now());
        true
    }
}

impl UserWorkspaceMemoryService {
    pub(in crate::workspace::memory) fn with_maintenance(
        config: Arc<RwLock<TalosConfig>>,
        history: Arc<talos_store::SqliteExecutionStore>,
        router: Arc<dyn LlmProviderRouter>,
    ) -> Self {
        Self {
            maintenance: Some(Arc::new(Maintenance {
                config,
                history,
                router,
                recent: Mutex::default(),
                reviewed: Default::default(),
            })),
        }
    }

    pub(crate) async fn apply_model_update(
        &self,
        scope: &MemoryScope,
        session_id: &str,
        reflection: Option<UserWorkspaceMemorySnapshot>,
        update: Update,
    ) -> TalosResult<UserWorkspaceMemorySnapshot> {
        let on_error = |error: &KnowledgeFormatError| {
            if error.kind() == KnowledgeFormatErrorKind::LimitExceeded {
                self.trigger(scope, session_id);
            }
        };
        let result = match (reflection, update) {
            (
                None,
                Update::ReplaceDocument {
                    content,
                    base_version,
                },
            ) => {
                UserWorkspaceMemoryDocument::parse(&content)
                    .inspect_err(on_error)
                    .map_err(map_write_error)?;
                self.replace_document(scope, content, base_version).await?
            }
            (None, update) => {
                // Typed tool writes always operate on the latest file under the lock.
                self.mutate(scope, |document| {
                    document
                        .apply_model_update(update, WorkspaceMemoryOrigin::Tool)
                        .inspect_err(on_error)
                })
                .await?
            }
            (Some(snapshot), update) => {
                let key = match &update {
                    Update::UpsertEntry { entry } => &entry.key,
                    Update::RemoveEntry { key } => key,
                    _ => return Err(TalosError::internal("Unsupported reflection update.")),
                };
                let document = valid_document(snapshot.clone())?;
                if document
                    .get_entry(key)
                    .is_some_and(|entry| !entry.is_managed())
                {
                    return Ok(snapshot);
                }
                let content = document
                    .apply_model_update(update, WorkspaceMemoryOrigin::Reflection)
                    .and_then(|document| document.render())
                    .inspect_err(on_error)
                    .map_err(map_write_error)?;
                self.replace_document(scope, content, expected_version(&snapshot))
                    .await?
            }
        };
        if high_watermark(&result)? {
            self.trigger(scope, session_id);
        }
        Ok(result)
    }

    fn trigger(&self, scope: &MemoryScope, session_id: &str) {
        if !self
            .maintenance
            .as_ref()
            .is_some_and(|runtime| runtime.reserve(scope))
        {
            return;
        }
        let service = self.clone();
        let scope = scope.clone();
        let session_id = session_id.to_owned();
        tokio::spawn(async move {
            if let Err(error) = service.cleanup(&scope, &session_id, true).await {
                talos_logging::report_error(&error);
            }
        });
    }

    pub(in crate::workspace::memory) async fn scheduled(
        &self,
        scope: &MemoryScope,
        session_id: &str,
    ) -> TalosResult<()> {
        self.cleanup(scope, session_id, false).await
    }

    async fn cleanup(
        &self,
        scope: &MemoryScope,
        session_id: &str,
        reserved: bool,
    ) -> TalosResult<()> {
        let Some(runtime) = &self.maintenance else {
            return Ok(());
        };
        let snapshot = self.read(scope).await?;
        let UserWorkspaceMemorySnapshot::Valid { document, .. } = &snapshot else {
            return Ok(());
        };
        let entries: Vec<_> = document
            .list_entries(Default::default())
            .map_err(map_format_error)?
            .into_iter()
            .filter(Entry::is_managed)
            .collect();
        let mut plan = runtime
            .reviewed
            .select(scope, |seen| cleanup::plan(&entries, seen));
        if plan.is_empty() || (!reserved && !runtime.reserve(scope)) {
            return Ok(());
        }
        let (session, _, _) = runtime.history.memory_session(session_id, scope).await?;
        if let Some(messages) = plan.prompt(&entries) {
            let call =
                crate::turns::builtin_model::chat(&runtime.config, &runtime.router, messages);
            match tokio::time::timeout(Duration::from_secs(20), call).await {
                Ok(Ok((response, usage))) => {
                    runtime
                        .history
                        .record_memory_usage(&session, ModelUsageKind::Memory, &usage)
                        .await?;
                    let skipped = plan.accept(&entries, &response.content);
                    runtime.reviewed.remember(
                        scope,
                        skipped
                            .into_iter()
                            .map(|pair| cleanup::fingerprints(&entries, pair)),
                    );
                }
                Ok(Err(error)) => talos_logging::report_error(&error),
                Err(_) => tracing::warn!("Workspace memory cleanup timed out"),
            }
        }
        if let Some((content, archive)) =
            plan.render(document, &entries).map_err(map_format_error)?
        {
            self.save_document(scope, content, expected_version(&snapshot), Some(archive))
                .await?;
        }
        Ok(())
    }
}

fn expected_version(snapshot: &UserWorkspaceMemorySnapshot) -> ExpectedFileVersion {
    snapshot
        .version_token()
        .map_or(ExpectedFileVersion::MustNotExist, |token| {
            ExpectedFileVersion::Match {
                version_token: token.to_owned(),
            }
        })
}

fn high_watermark(snapshot: &UserWorkspaceMemorySnapshot) -> TalosResult<bool> {
    let Some(document) = snapshot.document() else {
        return Ok(false);
    };
    Ok(
        snapshot.raw_content().chars().count() * 5 >= MEMORY_FILE_MAX_CHARS * 4
            || document
                .list_entries(Default::default())
                .map_err(map_format_error)?
                .len()
                * 5
                >= talos_memory::WORKSPACE_MEMORY_MAX_ENTRIES * 4,
    )
}

pub(super) async fn save_archive(scope: &MemoryScope, content: &str) -> TalosResult<()> {
    UserWorkspaceMemoryDocument::parse(content).map_err(map_format_error)?;
    let path = scope.workspace_root.join(format!(
        ".memory-archive-{}.md",
        workspace_revision(content)
    ));
    if let Some(metadata) = talos_fs::get_file_metadata(&path).await? {
        if !metadata.is_file
            || metadata.is_symlink
            || talos_fs::read_file(&path).await?.as_deref() != Some(content)
        {
            return Err(TalosError::new(
                talos_error::ErrorCode::Conflict,
                "Workspace memory archive changed.",
            ));
        }
        return Ok(());
    }
    talos_fs::write_file(&path, content).await
}

#[cfg(all(test, unix))]
#[tokio::test]
async fn user_workspace_archive_rejects_identical_content_through_a_symlink() {
    let root = tempfile::tempdir().unwrap();
    let scope = MemoryScope {
        workspace_id: "default".into(),
        user_id: "alice".into(),
        workspace_root: root.path().into(),
    };
    let text = UserWorkspaceMemoryDocument::template(producer(&scope))
        .unwrap()
        .render()
        .unwrap();
    let target = root.path().join("other.md");
    std::fs::write(&target, &text).unwrap();
    let path = root
        .path()
        .join(format!(".memory-archive-{}.md", workspace_revision(&text)));
    std::os::unix::fs::symlink(target, path).unwrap();
    assert!(save_archive(&scope, &text)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::Conflict));
}
