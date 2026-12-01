//! Snapshot the pre-removal local resources in the transaction observing deletion.
use super::DatabaseSessionStore;
use talos_error::{TalosError, TalosResult};
use talos_storage::StorageTransaction;

pub(crate) async fn capture_removal_boundary(
    tx: &mut dyn StorageTransaction,
    owner: &str,
    computer: &str,
) -> TalosResult<()> {
    if !tx
        .query(
            "SELECT 1 FROM local_computer_retirements WHERE node_id = ? AND owner_user_id = ?",
            &[computer, owner],
        )
        .await?
        .is_empty()
    {
        return Ok(());
    }
    tx.execute(
        "INSERT INTO local_computer_retirements(node_id, owner_user_id) VALUES (?, ?)",
        &[computer, owner],
    )
    .await?;
    tx.execute("INSERT INTO local_computer_retirement_resources(node_id,kind,resource_id) SELECT ?, 'session', session_key FROM sessions WHERE execution_node_id = 'embedded' AND user_id = ?", &[computer, owner]).await?;
    tx.execute("INSERT INTO local_computer_retirement_resources(node_id,kind,resource_id) SELECT ?, 'project', project_id FROM projects WHERE execution_node_id = 'embedded' AND user_id = ?", &[computer, owner]).await?;
    Ok(())
}

impl super::DatabaseSessionStore {
    pub async fn local_registration_retired(
        &self,
        owner: &str,
        computer: &str,
    ) -> TalosResult<bool> {
        Ok(!self.storage.query("SELECT 1 FROM local_computer_retirements WHERE node_id = ? AND owner_user_id = ? AND finalized = 1", &[computer, owner]).await?.is_empty())
    }
    /// An authenticated deletion response and a Sync import establish the same
    /// durable boundary. Retrying cannot include subsequently created local work.
    pub async fn record_local_registration_removal(
        &self,
        owner: &str,
        computer: &str,
    ) -> TalosResult<()> {
        let mut tx = self.storage.begin_transaction().await?;
        capture_removal_boundary(&mut *tx, owner, computer).await?;
        tx.commit().await
    }
}

impl DatabaseSessionStore {
    /// Preserve the canonical identity of historical local records before an
    /// explicitly deleted enrollment is replaced.
    pub async fn retire_local_registration(
        &self,
        user_id: &str,
        computer_id: &str,
    ) -> TalosResult<()> {
        let mut tx = self.storage.begin_transaction().await?;
        crate::session::capture_removal_boundary(&mut *tx, user_id, computer_id).await?;
        if !tx.query("SELECT 1 FROM local_computer_retirements WHERE node_id = ? AND owner_user_id = ? AND finalized = 1", &[computer_id, user_id]).await?.is_empty() {
            tx.commit().await?;
            return Ok(());
        }
        if !tx.query("SELECT 1 FROM sessions s JOIN agent_active_turns a ON a.session_id = s.session_key JOIN local_computer_retirement_resources r ON r.resource_id = s.session_key AND r.kind = 'session' WHERE r.node_id = ? AND s.execution_node_id = 'embedded' AND s.user_id = ? LIMIT 1", &[computer_id, user_id]).await?.is_empty() {
            return Err(TalosError::localized(talos_error::ErrorLocalization::ComputerDeletionActive));
        }
        tx.execute("UPDATE sessions SET execution_node_id = ? WHERE execution_node_id = 'embedded' AND user_id = ? AND session_key IN (SELECT resource_id FROM local_computer_retirement_resources WHERE node_id = ? AND kind = 'session')", &[computer_id, user_id, computer_id]).await?;
        tx.execute("UPDATE projects SET execution_node_id = ? WHERE execution_node_id = 'embedded' AND user_id = ? AND project_id IN (SELECT resource_id FROM local_computer_retirement_resources WHERE node_id = ? AND kind = 'project')", &[computer_id, user_id, computer_id]).await?;
        tx.execute("UPDATE local_computer_retirements SET finalized = 1 WHERE node_id = ? AND owner_user_id = ?", &[computer_id, user_id]).await?;
        tx.commit().await?;
        Ok(())
    }
}
