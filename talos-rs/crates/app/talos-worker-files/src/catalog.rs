//! The Worker owns local file metadata and resolves Library references from
//! its authoritative journal before applying tags, cursor and page size.
use super::{storage, FileService};
use std::{collections::BTreeSet, sync::Arc};
use talos_agent_store::WorkerExecutionStore;
use talos_error::{TalosError, TalosResult};
use talos_store::file::DatabaseFileStore;

impl FileService {
    pub async fn open_standalone(config: &talos_config::Config) -> TalosResult<Arc<Self>> {
        let data = config.talos_paths().data_dir;
        tokio::fs::create_dir_all(&data)
            .await
            .map_err(|err| TalosError::internal_with_source("Create Worker data directory", err))?;
        let path = data.join("worker-files.sqlite");
        let catalog = talos_storage::SqliteStorage::new(
            path.to_str()
                .ok_or_else(|| TalosError::internal("Invalid Worker catalog path"))?,
        )
        .await?;
        let files = Arc::new(Self::from_catalog(
            Arc::new(DatabaseFileStore::standalone(catalog).await?),
            None,
            storage::build_file_operators(&config.storage.files)?,
            config.storage.files.clone(),
            data.join("uploads"),
        )?);
        files.reconcile_incomplete().await?;
        Ok(files)
    }

    pub fn set_history(&self, store: Arc<WorkerExecutionStore>) {
        let _ = self.history.set(store);
    }

    pub(super) async fn session_files(
        &self,
        id: Option<&str>,
    ) -> TalosResult<Option<BTreeSet<String>>> {
        let (Some(history), Some(id)) = (self.history.get(), id) else {
            return Ok(None);
        };
        let Some(session) = history.session_scope(id).await? else {
            // Embedded legacy Sessions can have only product events. A standalone
            // catalog without a journal entry still returns an empty page.
            return Ok(None);
        };
        let mut ids = BTreeSet::new();
        let mut after_cursor = None;
        loop {
            let page = history
                .read_events(agent_protocol::AgentSessionEventsParams {
                    session: session.clone(),
                    after_cursor,
                    limit: agent_protocol::MAX_EXECUTION_PAGE_EVENTS,
                })
                .await?;
            for item in page.events {
                let payload = serde_json::to_value(item.event.payload).map_err(|err| {
                    TalosError::internal_with_source("Read Session file references", err)
                })?;
                collect_files(&payload, &mut ids);
            }
            if !page.has_more {
                break;
            }
            after_cursor = Some(page.next_cursor);
        }
        Ok(Some(ids))
    }
}

fn collect_files(payload: &serde_json::Value, ids: &mut BTreeSet<String>) {
    match payload {
        serde_json::Value::Object(fields) => {
            if let Some(id) = fields.get("fileId").and_then(serde_json::Value::as_str) {
                ids.insert(id.to_owned());
            }
            for value in fields.values() {
                collect_files(value, ids);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                collect_files(item, ids);
            }
        }
        _ => {}
    }
}
