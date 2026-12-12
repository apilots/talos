//! Read and encode persisted Session records without exposing storage diagnostics to callers.

use super::DatabaseSessionStore;
use crate::session::{SessionRecord, SessionTreeIdentity};
use crate::sqlite_helpers::{encode_json, non_negative_i64_as};
use serde_json::Value;
use talos_agent_api::AgentEventPayload;
use talos_error::{TalosError, TalosResult};
use talos_storage::Row;
use talos_types::talos::TalosSessionEnvironment;
use talos_types::{AgentPath, SessionConf, SessionUsage, DEFAULT_SESSION_TITLE};

impl DatabaseSessionStore {
    pub(crate) fn normalized_optional_string(value: Option<String>) -> Option<String> {
        value.and_then(|raw| {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        })
    }

    pub(crate) fn parse_session_record(row: &Row) -> TalosResult<SessionRecord> {
        let message_count = non_negative_i64_as(row, "message_count");
        let id = row.get_string("session_key").unwrap_or_default();
        let usage = Self::parse_column(row, &id, "usage_json", |raw| serde_json::from_str(&raw))?;
        let source_type = Self::parse_column(row, &id, "source_type", |raw| {
            serde_json::from_value(Value::String(raw))
        })?;
        let source_provider = Self::parse_column(row, &id, "source_provider", |raw| {
            serde_json::from_value(Value::String(raw))
        })?;
        let environment = Self::parse_column(row, &id, "environment_json", |raw| {
            serde_json::from_str(&raw)
        })?;

        let parent_session_id =
            Self::normalized_optional_string(row.get_string("parent_session_id"));
        let parent_turn_id = Self::normalized_optional_string(row.get_string("parent_turn_id"));
        let tree_root_session_id =
            Self::normalized_optional_string(row.get_string("tree_root_session_id"));
        let agent_path = Self::normalized_optional_string(row.get_string("agent_path"))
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
            parent_session_id,
            parent_turn_id,
            tree_root_session_id,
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
        let conf = Self::parse_column(row, &id, "conf_json", |raw| serde_json::from_str(&raw))?;
        let agent_id =
            Self::normalized_optional_string(row.get_string("agent_id")).ok_or_else(|| {
                TalosError::internal("Session is missing its agent binding.")
                    .context(format!("session '{id}' is missing its agent binding"))
            })?;
        let execution_node_id = Self::normalized_optional_string(
            row.get_string("execution_node_id"),
        )
        .ok_or_else(|| {
            TalosError::internal("Session is missing its execution node binding.").context(format!(
                "session '{id}' is missing its execution node binding"
            ))
        })?;

        let workspace_id = Self::normalized_optional_string(row.get_string("workspace_id"))
            .ok_or_else(|| {
                TalosError::internal("Session is missing its workspace binding.")
                    .context(format!("session '{id}' is missing its workspace binding"))
            })?;

        let session_kind = Self::parse_column(row, &id, "session_kind", |raw| {
            serde_json::from_value(Value::String(raw))
        })?;
        Ok(SessionRecord {
            id,
            session_kind,
            agent_id,
            execution_node_id,
            tree_identity,
            workspace_id,
            title: row
                .get_string("title")
                .filter(|title| !title.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_SESSION_TITLE.to_string()),
            user_id: row.get_string("user_id").unwrap_or_default(),
            source_type,
            source_provider,
            channel_id: Self::normalized_optional_string(row.get_string("channel_id")),
            thread_id: Self::normalized_optional_string(row.get_string("thread_id")),
            environment,
            created_at: non_negative_i64_as(row, "created_at"),
            last_activity: non_negative_i64_as(row, "last_activity"),
            message_count,
            latest_turn_seq: non_negative_i64_as(row, "latest_turn_seq"),
            memory_processed_until_event_seq: non_negative_i64_as(
                row,
                "memory_processed_until_event_seq",
            ),
            usage,
            conf,
            project_id: Self::normalized_optional_string(row.get_string("project_id")),
            current_directory: Self::normalized_optional_string(
                row.get_string("current_directory"),
            )
            .map(std::path::PathBuf::from),
            pinned: row.get_i64("pinned").unwrap_or_default() != 0,
        })
    }

    fn parse_column<T>(
        row: &Row,
        session_id: &str,
        column: &str,
        decode: impl FnOnce(String) -> serde_json::Result<T>,
    ) -> TalosResult<T> {
        let raw = row.get_string(column).ok_or_else(|| {
            TalosError::internal(
                "The stored session is missing a required field; technical details were withheld.",
            )
            .context(format!("session '{session_id}' is missing {column}"))
        })?;
        decode(raw).map_err(|error| {
            let diagnostic = format!("parse session '{session_id}' {column}: {error}");
            TalosError::internal_with_source(
                "Parse session; technical details were withheld.",
                error,
            )
            .context(diagnostic)
        })
    }
}

impl DatabaseSessionStore {
    pub(super) fn build_conf_json(conf: &SessionConf) -> TalosResult<String> {
        encode_json(conf, "session state")
    }

    pub(super) fn build_environment_json(
        environment: Option<&TalosSessionEnvironment>,
    ) -> TalosResult<String> {
        encode_json(&environment, "session state")
    }

    pub(super) fn build_usage_json(usage: &SessionUsage) -> TalosResult<String> {
        encode_json(usage, "session state")
    }
}

impl DatabaseSessionStore {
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
                let id = row.get_string("session_key").ok_or_else(|| {
                    TalosError::internal("Session activity identity is unavailable.")
                })?;
                let active = if row.get_string("local_session_id").is_some() {
                    true
                } else if let Some(raw) = row.get_string("payload_json") {
                    let payload: AgentEventPayload =
                        serde_json::from_str(&raw).map_err(|error| {
                            TalosError::internal_with_source(
                                "Session activity fact is invalid.",
                                error,
                            )
                        })?;
                    !payload.is_terminal()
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
        let sql = "SELECT session_key, session_kind, agent_id, execution_node_id, parent_session_id, parent_turn_id, tree_root_session_id, agent_path, title, user_id, source_type, source_provider, channel_id, thread_id, environment_json, created_at, last_activity, message_count, latest_turn_seq, memory_processed_until_event_seq, usage_json, conf_json, workspace_id, project_id, current_directory, pinned FROM sessions WHERE session_key = ?";
        let rows = self.storage.query(sql, &[session_key]).await?;
        Ok(rows.into_iter().next())
    }

    pub(super) async fn fetch_session_in_transaction(
        transaction: &mut dyn talos_storage::StorageTransaction,
        session_id: &str,
    ) -> TalosResult<Option<SessionRecord>> {
        let rows = transaction
            .query(
                "SELECT session_key, session_kind, agent_id, execution_node_id, parent_session_id, parent_turn_id, tree_root_session_id, agent_path, title, user_id, source_type, source_provider, channel_id, thread_id, environment_json, created_at, last_activity, message_count, latest_turn_seq, memory_processed_until_event_seq, usage_json, conf_json, workspace_id, project_id, current_directory, pinned FROM sessions WHERE session_key = ?",
                &[session_id],
            )
            .await?;
        rows.first().map(Self::parse_session_record).transpose()
    }
}
