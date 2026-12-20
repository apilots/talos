//! Product-side bindings and wake hints for Worker-owned automation.
use crate::sqlite_helpers::{encode_json, StorageQueryExt, StorageRowExt};
use std::sync::Arc;
use talos_error::{TalosError, TalosResult};
use talos_storage::Storage;

#[derive(Clone)]
pub struct DatabaseAutomationStore {
    storage: Arc<dyn Storage>,
}
impl DatabaseAutomationStore {
    pub fn new(storage: Arc<dyn Storage>) -> Self {
        Self { storage }
    }

    pub async fn list_binding(
        &self,
        owner: &str,
        node: &str,
        excluded: Option<&str>,
    ) -> TalosResult<Option<String>> {
        let rows = self.storage.query(
            "SELECT session_key FROM sessions WHERE user_id=? AND execution_node_id=?
            AND execution_architecture='worker' AND NULLIF(parent_session_id,'') IS NULL AND session_key<>? ORDER BY last_activity DESC,session_key LIMIT 1",
            &[owner, node,excluded.unwrap_or_default()],
        ).await?;
        Ok(rows.first().and_then(|row| row.get_string("session_key")))
    }

    pub async fn validate_bindings(
        &self,
        owner: &str,
        node: &str,
        ids: &[String],
    ) -> TalosResult<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let raw = encode_json(&ids, "automation bindings")?;
        if self.storage.exists("SELECT 1 FROM json_each(?) j WHERE NOT EXISTS(SELECT 1 FROM sessions s WHERE s.session_key=j.value AND s.user_id=? AND s.execution_node_id=? AND s.execution_architecture='worker' AND NULLIF(s.parent_session_id,'') IS NULL)", &[&raw,owner,node]).await? {
            return Err(TalosError::authorization_denied());
        }
        Ok(())
    }

    pub async fn replace_wake_hint(
        &self,
        node: &str,
        hint: Option<(&str, i64)>,
    ) -> TalosResult<()> {
        let mut tx = self.storage.begin_transaction().await?;
        tx.execute("DELETE FROM automation_routes WHERE session_id IN (SELECT session_key FROM sessions WHERE execution_node_id=?)",&[node]).await?;
        if let Some((session_id, due)) = hint {
            let changed = tx
                .execute(
                    "INSERT INTO automation_routes(session_id,due_at)
                SELECT session_key,? FROM sessions WHERE session_key=? AND execution_node_id=?
                    AND execution_architecture='worker' AND NULLIF(parent_session_id,'') IS NULL",
                    &[&due.to_string(), session_id, node],
                )
                .await?;
            if changed != 1 {
                tx.rollback().await?;
                return Err(TalosError::authorization_denied());
            }
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn due_sessions(&self, now: i64) -> TalosResult<Vec<String>> {
        let rows = self
            .storage
            .query(
                "SELECT r.session_id FROM automation_routes r
             JOIN sessions s ON s.session_key=r.session_id
             JOIN managed_workers m ON m.node_id=s.execution_node_id
             WHERE r.due_at<=CAST(? AS INTEGER) AND m.desired='idle_sleep'
             AND m.owner_user_id=s.user_id AND s.execution_architecture='worker'
             AND NULLIF(s.parent_session_id,'') IS NULL ORDER BY r.session_id",
                &[&now.to_string()],
            )
            .await?;
        rows.into_iter()
            .map(|row| row.req_str("session_id", "Invalid automation Session"))
            .collect()
    }
}

#[cfg(test)]
#[path = "goal_loop_tests.rs"]
mod tests;
