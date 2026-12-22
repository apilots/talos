//! Read and encode persisted Session records without exposing storage diagnostics to callers.

use super::DatabaseSessionStore;
use crate::session::SessionBinding;
use crate::sqlite_helpers::{non_negative_i64_as, StorageQueryExt, StorageRowExt};
use talos_error::{TalosError, TalosResult};
use talos_storage::Row;

pub(super) const SESSION_COLUMNS: &str = "session_key, session_kind, agent_id, execution_node_id, tree_root_session_id, user_id, source_type, source_provider, created_at, workspace_id, project_id";

impl DatabaseSessionStore {
    #[cfg(test)]
    pub(crate) fn normalized_optional_string(value: Option<String>) -> Option<String> {
        crate::sqlite_helpers::normalized_optional_string(value)
    }

    pub(crate) fn parse_session_record(row: &Row) -> TalosResult<SessionBinding> {
        let id = row.get_string("session_key").unwrap_or_default();
        let tree_root_session_id = row.opt_trimmed("tree_root_session_id");
        if tree_root_session_id.as_deref() == Some(id.as_str()) {
            return Err(TalosError::internal("Session cannot be its own tree root."));
        }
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
        let created_at = non_negative_i64_as(row, "created_at");
        Ok(SessionBinding {
            id,
            session_kind: row.enum_col("session_kind", "session kind")?,
            agent_id,
            execution_node_id,
            tree_root_session_id,
            workspace_id,
            user_id: row.get_string("user_id").unwrap_or_default(),
            source_type: row.enum_col("source_type", "session source_type")?,
            source_provider: row.enum_col("source_provider", "session source_provider")?,
            created_at,
            project_id: row.opt_trimmed("project_id"),
        })
    }

    pub(super) async fn fetch_session_row(&self, session_key: &str) -> TalosResult<Option<Row>> {
        let sql = format!(
            "SELECT {SESSION_COLUMNS} FROM sessions WHERE session_key = ? AND registered = 1"
        );
        self.storage.query_opt(&sql, &[session_key]).await
    }
}
