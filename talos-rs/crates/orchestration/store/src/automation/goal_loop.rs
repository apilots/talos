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
            AND read_only=0 AND tree_root_session_id IS NULL AND session_key<>? ORDER BY created_at DESC,session_key LIMIT 1",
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
        if self.storage.exists("SELECT 1 FROM json_each(?) j WHERE NOT EXISTS(SELECT 1 FROM sessions s WHERE s.session_key=j.value AND s.user_id=? AND s.execution_node_id=? AND s.read_only=0 AND s.tree_root_session_id IS NULL)", &[&raw,owner,node]).await? {
            return Err(TalosError::authorization_denied());
        }
        Ok(())
    }

    pub async fn replace_wake_hint(
        &self,
        node: &str,
        hint: Option<(&str, i64)>,
    ) -> TalosResult<()> {
        let Some((session, due)) = hint else {
            self.storage.execute(
                "UPDATE managed_workers SET wake_session_id=NULL,wake_due_at=NULL WHERE node_id=?",
                &[node],
            ).await?;
            return Ok(());
        };
        let changed = self.storage.execute(
            "UPDATE managed_workers SET wake_session_id=?1,wake_due_at=?2 WHERE node_id=?3
             AND EXISTS (SELECT 1 FROM sessions WHERE session_key=?1 AND execution_node_id=?3
                AND user_id=managed_workers.owner_user_id AND read_only=0 AND tree_root_session_id IS NULL)",
            &[session,&due.to_string(),node],
        ).await?;
        if changed != 1 {
            return Err(TalosError::authorization_denied());
        }
        Ok(())
    }

    pub async fn due_sessions(&self, now: i64) -> TalosResult<Vec<String>> {
        let rows = self
            .storage
            .query(
                "SELECT s.session_key AS session_id FROM managed_workers m
             JOIN sessions s ON s.session_key=m.wake_session_id AND s.execution_node_id=m.node_id
             WHERE m.wake_due_at<=CAST(? AS INTEGER) AND m.desired='idle_sleep'
             AND m.owner_user_id=s.user_id AND s.read_only=0
             AND s.tree_root_session_id IS NULL ORDER BY s.session_key",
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
