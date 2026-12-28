//! The execution runtime owns local file metadata and resolves Library references from
//! its authoritative journal before applying tags, cursor and page size.
use super::FileService;
use std::{collections::BTreeSet, sync::Arc};
use talos_error::{TalosError, TalosResult};
use talos_store::SqliteExecutionStore;

impl FileService {
    /// Connect before execution startup. The runtime recovers uploads only after
    /// the exclusive startup owner has installed the execution schema.
    pub async fn connect(config: &talos_config::Config) -> TalosResult<Arc<Self>> {
        let catalog = talos_storage::SqliteStorage::new(
            config
                .talos_paths()
                .sqlite_db
                .to_str()
                .ok_or_else(|| TalosError::internal("Invalid execution catalog path"))?,
        )
        .await?;
        Self::open(config, &catalog)
    }

    pub fn set_history(&self, store: Arc<SqliteExecutionStore>) {
        let _ = self.history.set(store);
    }

    pub(super) async fn session_files(
        &self,
        id: Option<&str>,
    ) -> TalosResult<Option<BTreeSet<String>>> {
        let Some(id) = id else {
            return Ok(None);
        };
        let Some(history) = self.history.get() else {
            return Ok(Some(BTreeSet::new()));
        };
        let mut ids = history.session_artifact_files(id).await?;
        let Some(session) = history.session_scope(id).await? else {
            return Ok(Some(ids));
        };
        if session.session_kind == talos_types::SessionKind::Work {
            // Work delivers selected files through its owner's public reply.
            return Ok(Some(BTreeSet::new()));
        }
        if session.session_kind == talos_types::SessionKind::Primary {
            // Only explicit publications, user attachments and public replies are visible.
            ids.extend(history.primary_file_ids(&session).await?);
            return Ok(Some(ids));
        }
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
