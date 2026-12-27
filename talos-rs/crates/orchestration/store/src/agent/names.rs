use super::*;
use talos_storage::StorageTransaction;

/// Whether the current write may release its claim after a confirmed rejection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentNameClaim {
    New,
    Existing,
}

impl SqliteAgentStore {
    pub(super) async fn check_name(
        transaction: &mut dyn StorageTransaction,
        agent_id: &str,
        name: &str,
    ) -> TalosResult<()> {
        let conflicting = transaction
            .query(
                "SELECT 1 AS occupied
                 FROM agents
                 WHERE retired=0 AND system=0 AND name_key=lower(trim(?))
                   AND agent_id<>?
                 LIMIT 1",
                &[name, agent_id],
            )
            .await?;
        if !conflicting.is_empty() {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "An Agent with this name already exists on this Computer.",
            ));
        }
        Ok(())
    }

    /// Check committed observations and claim the name in one write transaction.
    /// Agent names are unique on this Computer, case-insensitively.
    /// Callers must authorize the target and own its Computer inventory guard until publication or recovery.
    pub(super) async fn reserve_name_claim(
        &self,
        target: &AgentRef,
        name: &str,
    ) -> TalosResult<AgentNameClaim> {
        let name = name.trim();
        let mut transaction = self.storage.begin_transaction().await?;
        if merge::is_merged(transaction.as_mut(), &target.agent_id).await? {
            transaction.rollback().await?;
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Merged Agent identities cannot be reused.",
            ));
        }
        if let Err(error) = Self::check_name(transaction.as_mut(), &target.agent_id, name).await {
            transaction.rollback().await?;
            return Err(error);
        }
        let inserted = transaction
            .execute(
                "INSERT INTO agents(name_key,agent_id,system,retired,created_at,pending)
                 VALUES (lower(?),?,0,0,0,1)
                 ON CONFLICT(agent_id,name_key) WHERE pending=1 DO NOTHING",
                &[name, &target.agent_id],
            )
            .await?;
        let claim = if inserted == 1 {
            AgentNameClaim::New
        } else {
            let existing = transaction
                .query(
                    "SELECT 1 FROM agents WHERE pending=1 AND name_key=lower(?) AND agent_id=?",
                    &[name, &target.agent_id],
                )
                .await?;
            if existing.is_empty() {
                transaction.rollback().await?;
                return Err(TalosError::authorization_denied());
            }
            AgentNameClaim::Existing
        };
        transaction.commit().await?;
        Ok(claim)
    }

    /// Release a new claim after its runtime has confirmed rejection.
    /// Callers retain the same Computer inventory guard as for reservation.
    pub(super) async fn release_name_claim(
        &self,
        target: &AgentRef,
        name: &str,
    ) -> TalosResult<()> {
        self.storage
            .execute(
                "DELETE FROM agents WHERE pending=1 AND name_key=lower(?) AND agent_id=?",
                &[name.trim(), &target.agent_id],
            )
            .await?;
        Ok(())
    }

    /// Clear pending name reservations after observing a local snapshot.
    /// Local writes and snapshots serialize under the local inventory guard.
    /// Pending reservations guard YAML + SQLite publication within one process;
    /// cross-process Agent writes are out of scope because only Desktop/Web
    /// manage Agent definitions (TUI has no such entry).
    pub(super) async fn reconcile_name_reservations(
        transaction: &mut dyn StorageTransaction,
    ) -> TalosResult<()> {
        transaction
            .execute("DELETE FROM agents WHERE pending=1", &[])
            .await?;
        Ok(())
    }

    /// Clear the name covered by a confirmed mutation in the same transaction.
    /// Writes for other names may still be pending even for the same Agent.
    pub(super) async fn clear_name_reservation(
        transaction: &mut dyn StorageTransaction,
        target: &AgentRef,
        name: &str,
    ) -> TalosResult<()> {
        transaction
            .execute(
                "DELETE FROM agents WHERE pending=1 AND name_key=lower(?) AND agent_id=?",
                &[name.trim(), &target.agent_id],
            )
            .await?;
        Ok(())
    }
}
