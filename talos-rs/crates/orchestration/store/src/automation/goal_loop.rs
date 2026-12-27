//! Product-side bindings for execution-owned automation.
use crate::sqlite_helpers::{encode_json, StorageQueryExt};
use std::sync::Arc;
use talos_error::{TalosError, TalosResult};
use talos_storage::Storage;

// Recheck the published root at read time. A historical conversation can still
// have settings and a binding after its Agent has been retired.
const ELIGIBLE_ROOT: &str = "s.settings IS NOT NULL AND NOT s.read_only AND NOT s.retired
    AND NOT EXISTS (SELECT 1 FROM swarm_private_sessions WHERE session_id=s.session_key)
    AND s.tree_root_session_id IS NULL AND (s.kind='standard' OR (s.kind='primary' AND EXISTS(
        SELECT 1 FROM agent_session_roots r WHERE r.session_id=s.session_key AND r.kind='primary' AND r.writable)))";

#[derive(Clone)]
pub struct SqliteAutomationStore {
    storage: Arc<dyn Storage>,
}
impl SqliteAutomationStore {
    pub fn new(storage: Arc<dyn Storage>) -> Self {
        Self { storage }
    }

    pub async fn list_binding(
        &self,
        owner: &str,
        excluded: Option<&str>,
    ) -> TalosResult<Option<String>> {
        let rows = self
            .storage
            .query(
                &format!(
                    "SELECT session_key FROM sessions s WHERE user_id=?
            AND {ELIGIBLE_ROOT} AND session_key<>? ORDER BY created_at DESC,session_key LIMIT 1"
                ),
                &[owner, excluded.unwrap_or_default()],
            )
            .await?;
        Ok(rows.first().and_then(|row| row.get_string("session_key")))
    }

    pub async fn validate_bindings(&self, owner: &str, ids: &[String]) -> TalosResult<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let raw = encode_json(&ids, "automation bindings")?;
        if self
            .storage
            .exists(
                &format!(
                    "SELECT 1 FROM json_each(?) j WHERE NOT EXISTS(SELECT 1 FROM sessions s
            WHERE s.session_key=j.value AND s.user_id=? AND {ELIGIBLE_ROOT})"
                ),
                &[&raw, owner],
            )
            .await?
        {
            return Err(TalosError::authorization_denied());
        }
        Ok(())
    }
}
