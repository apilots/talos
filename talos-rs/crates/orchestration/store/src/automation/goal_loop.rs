//! Product-side bindings for Worker-owned automation.
use crate::sqlite_helpers::{encode_json, StorageQueryExt};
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
            AND registered=1 AND read_only=0 AND tree_root_session_id IS NULL AND session_key<>? ORDER BY created_at DESC,session_key LIMIT 1",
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
        if self.storage.exists("SELECT 1 FROM json_each(?) j WHERE NOT EXISTS(SELECT 1 FROM sessions s WHERE s.session_key=j.value AND s.user_id=? AND s.execution_node_id=? AND s.registered=1 AND s.read_only=0 AND s.tree_root_session_id IS NULL)", &[&raw,owner,node]).await? {
            return Err(TalosError::authorization_denied());
        }
        Ok(())
    }
}
