//! Retire only bindings present when this host observed its registration removal.
use super::DatabaseSessionStore;
use crate::node::deletion::REVOCATION;
use talos_error::{TalosError, TalosResult};
use talos_storage::StorageTransaction;

async fn capture(tx: &mut dyn StorageTransaction, owner: &str, node: &str) -> TalosResult<()> {
    // Both tables use AUTOINCREMENT. Retrying after a crash must never advance these bounds.
    let changed = tx.execute(
        &format!("INSERT INTO agent_nodes(node_id,owner_user_id,display_name,mode,status,created_at,updated_at,revoked,session_limit,project_limit)
         SELECT ?1,?2,'','remote','disabled',0,0,1,(SELECT coalesce(max(id),0) FROM sessions),
                                  (SELECT coalesce(max(id),0) FROM projects)
         WHERE NOT EXISTS (SELECT 1 FROM agent_nodes WHERE node_id=?1 AND owner_user_id IS NOT ?2)
         ON CONFLICT(node_id) DO UPDATE SET {REVOCATION}, session_limit=coalesce(session_limit,excluded.session_limit),
            project_limit=coalesce(project_limit,excluded.project_limit)
         WHERE owner_user_id=excluded.owner_user_id AND mode='remote'"),
        &[node, owner],
    ).await?;
    if changed != 1 {
        return Err(TalosError::authorization_denied());
    }
    Ok(())
}

impl DatabaseSessionStore {
    pub async fn local_registration_retired(&self, owner: &str, node: &str) -> TalosResult<bool> {
        Ok(!self.storage.query("SELECT 1 FROM agent_nodes WHERE node_id=? AND owner_user_id=? AND revoked=1 AND session_limit=-1", &[node, owner]).await?.is_empty())
    }

    pub async fn record_local_registration_removal(
        &self,
        owner: &str,
        node: &str,
    ) -> TalosResult<()> {
        let mut tx = self.storage.begin_transaction().await?;
        capture(&mut *tx, owner, node).await?;
        tx.commit().await
    }

    pub async fn retire_local_registration(&self, owner: &str, node: &str) -> TalosResult<()> {
        let mut tx = self.storage.begin_transaction().await?;
        capture(&mut *tx, owner, node).await?;
        tx.execute(
            "UPDATE sessions SET execution_node_id=?1 WHERE execution_node_id='embedded'
             AND user_id=?2 AND id <= (SELECT session_limit FROM agent_nodes WHERE node_id=?1 AND revoked=1)",
            &[node, owner],
        ).await?;
        tx.execute(
            "UPDATE projects SET execution_node_id=?1 WHERE execution_node_id='embedded'
             AND user_id=?2 AND id <= (SELECT project_limit FROM agent_nodes WHERE node_id=?1 AND revoked=1)",
            &[node, owner],
        ).await?;
        tx.execute("UPDATE agent_nodes SET session_limit=-1,project_limit=-1 WHERE node_id=? AND owner_user_id=? AND revoked=1", &[node,owner]).await?;
        tx.commit().await
    }
}
