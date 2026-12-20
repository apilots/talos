//! Read and encode persisted Session records without exposing storage diagnostics to callers.

use super::DatabaseSessionStore;
use crate::session::{SessionRecord, SessionTreeIdentity};
use crate::sqlite_helpers::{decode_json, non_negative_i64_as, StorageQueryExt, StorageRowExt};
use talos_agent_api::AgentEventPayload;
use talos_error::{TalosError, TalosResult};
use talos_storage::{Row, StorageTransaction};
use talos_types::{AgentPath, DEFAULT_SESSION_TITLE};

pub(super) const SESSION_COLUMNS: &str = "session_key, session_kind, agent_id, execution_node_id, parent_session_id, parent_turn_id, tree_root_session_id, agent_path, legacy_title, user_id, source_type, source_provider, channel_id, thread_id, environment_json, created_at, last_activity, message_count, latest_turn_seq, memory_processed_until_event_seq, usage_json, conf_json, workspace_id, project_id, current_directory, legacy_pinned";

impl DatabaseSessionStore {
    #[cfg(test)]
    pub(crate) fn normalized_optional_string(value: Option<String>) -> Option<String> {
        crate::sqlite_helpers::normalized_optional_string(value)
    }

    pub(crate) fn parse_session_record(row: &Row) -> TalosResult<SessionRecord> {
        let id = row.get_string("session_key").unwrap_or_default();
        let agent_path = row
            .opt_trimmed("agent_path")
            .map(|path| {
                path.parse::<AgentPath>().map_err(|error| {
                    let diagnostic = format!("session '{id}' has invalid agent path: {error}");
                    TalosError::internal_with_source(
                        "Session has invalid agent path; technical details were withheld.",
                        error,
                    )
                    .context(diagnostic)
                })
            })
            .transpose()?;
        let tree_identity = match (
            row.opt_trimmed("parent_session_id"),
            row.opt_trimmed("parent_turn_id"),
            row.opt_trimmed("tree_root_session_id"),
            agent_path,
        ) {
            (None, None, None, None) => SessionTreeIdentity::Primary,
            (Some(session_id), Some(turn_id), Some(tree_root_session_id), Some(path)) => {
                SessionTreeIdentity::Subagent {
                    parent: talos_types::AgentTurnRef {
                        session_id,
                        turn_id,
                    },
                    tree_root_session_id,
                    path,
                }
            }
            _ => {
                return Err(
                    TalosError::internal("Session has incomplete subagent tree identity.").context(
                        format!("session '{id}' has incomplete subagent tree identity"),
                    ),
                );
            }
        };
        let agent_id = row.opt_trimmed("agent_id").ok_or_else(|| {
            TalosError::internal("Session is missing its agent binding.")
                .context(format!("session '{id}' is missing its agent binding"))
        })?;
        let execution_node_id = row.opt_trimmed("execution_node_id").ok_or_else(|| {
            TalosError::internal("Session is missing its execution node binding.").context(format!(
                "session '{id}' is missing its execution node binding"
            ))
        })?;
        let workspace_id = row.opt_trimmed("workspace_id").ok_or_else(|| {
            TalosError::internal("Session is missing its workspace binding.")
                .context(format!("session '{id}' is missing its workspace binding"))
        })?;
        let environment = row
            .json_col("environment_json", "session environment")
            .map_err(|error| error.context(format!("parse session '{id}' environment_json")))?;
        let usage = row
            .json_col("usage_json", "session usage")
            .map_err(|error| error.context(format!("parse session '{id}' usage_json")))?;
        let conf = row
            .json_col("conf_json", "session conf")
            .map_err(|error| error.context(format!("parse session '{id}' conf_json")))?;
        Ok(SessionRecord {
            id,
            session_kind: row.enum_col("session_kind", "session kind")?,
            agent_id,
            execution_node_id,
            tree_identity,
            workspace_id,
            title: row
                .opt_non_empty("legacy_title")
                .unwrap_or_else(|| DEFAULT_SESSION_TITLE.to_string()),
            user_id: row.get_string("user_id").unwrap_or_default(),
            source_type: row.enum_col("source_type", "session source_type")?,
            source_provider: row.enum_col("source_provider", "session source_provider")?,
            channel_id: row.opt_trimmed("channel_id"),
            thread_id: row.opt_trimmed("thread_id"),
            environment,
            created_at: non_negative_i64_as(row, "created_at"),
            last_activity: non_negative_i64_as(row, "last_activity"),
            message_count: non_negative_i64_as(row, "message_count"),
            latest_turn_seq: non_negative_i64_as(row, "latest_turn_seq"),
            memory_processed_until_event_seq: non_negative_i64_as(
                row,
                "memory_processed_until_event_seq",
            ),
            usage,
            conf,
            project_id: row.opt_trimmed("project_id"),
            current_directory: row
                .opt_trimmed("current_directory")
                .map(std::path::PathBuf::from),
            pinned: row.bool_col("legacy_pinned"),
        })
    }

    pub(super) async fn read_active_session_ids(
        &self,
        session_ids: &[String],
    ) -> TalosResult<std::collections::BTreeSet<String>> {
        let mut ids = std::collections::BTreeSet::new();
        if session_ids.is_empty() {
            return Ok(ids);
        }
        let mut tx = self.storage.begin_read_transaction().await?;
        // Stay below SQLite's bind limit; all batches share one committed cut.
        for batch in session_ids.chunks(500) {
            let placeholders = vec!["?"; batch.len()].join(", ");
            let sql = format!(
                r#"
                SELECT s.session_key, a.session_id AS local_session_id, e.payload_json
                FROM sessions s
                LEFT JOIN agent_active_turns a ON a.session_id = s.session_key
                LEFT JOIN visible_agent_events e ON a.session_id IS NULL
                    AND s.execution_node_id != 'embedded' AND e.event_seq = (
                        SELECT event_seq FROM visible_agent_events
                        WHERE session_id = s.session_key AND sequence IS NOT NULL
                        ORDER BY event_seq DESC LIMIT 1
                    )
                WHERE s.session_key IN ({placeholders})
            "#
            );
            let params = batch.iter().map(String::as_str).collect::<Vec<_>>();
            for row in tx.query(&sql, &params).await? {
                let id = row.req_str("session_key", "Session activity identity is unavailable.")?;
                let active = if row.get_string("local_session_id").is_some() {
                    true
                } else if let Some(raw) = row.get_string("payload_json") {
                    raw == "null"
                        || !decode_json::<AgentEventPayload>(&raw, "Session activity fact")?
                            .is_terminal()
                } else {
                    false
                };
                if active {
                    ids.insert(id);
                }
            }
        }
        tx.commit().await?;
        Ok(ids)
    }

    pub(super) async fn fetch_session_row(&self, session_key: &str) -> TalosResult<Option<Row>> {
        let sql = format!("SELECT {SESSION_COLUMNS} FROM sessions WHERE session_key = ?");
        self.storage.query_opt(&sql, &[session_key]).await
    }

    pub(super) async fn fetch_session_in_transaction(
        transaction: &mut dyn StorageTransaction,
        session_id: &str,
    ) -> TalosResult<Option<SessionRecord>> {
        let sql = format!("SELECT {SESSION_COLUMNS} FROM sessions WHERE session_key = ?");
        let rows = transaction.query(&sql, &[session_id]).await?;
        rows.first().map(Self::parse_session_record).transpose()
    }
}
