use super::*;
use talos_storage::StorageTransaction;

/// Whether the current write may release its claim after a confirmed rejection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentNameClaim {
    New,
    Existing,
}

impl StorageAgentMetadataStore {
    pub(super) async fn check_name(
        transaction: &mut dyn StorageTransaction,
        node_id: &str,
        agent_id: &str,
        name: &str,
    ) -> TalosResult<()> {
        let conflicting = transaction
            .query(
                "WITH target AS (SELECT node_id, owner_user_id FROM agent_nodes WHERE node_id=? AND revoked=0),
                      domain AS (
                          SELECT n.node_id FROM agent_nodes n CROSS JOIN target t
                          WHERE n.revoked=0 AND (n.node_id=t.node_id OR n.owner_user_id=t.owner_user_id)
                      )
                 SELECT 1 AS occupied
                 FROM agent_bindings a JOIN domain d ON d.node_id=a.node_id
                 WHERE a.retired=0 AND a.system=0 AND a.name_key=lower(?)
                   AND NOT (a.node_id=? AND a.agent_id=?)
                 LIMIT 1",
                &[node_id, name, node_id, agent_id],
            )
            .await?;
        if !conflicting.is_empty() {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "An Agent with this name already exists in the Computer's ownership domain.",
            ));
        }
        Ok(())
    }

    /// Check committed observations and claim the name in one write transaction.
    /// Remote Computers share a namespace with Computers of their registered owner.
    /// An ownerless Computer has its own namespace. Callers must authorize the target.
    /// The caller owns the target Computer's inventory guard until publication or recovery.
    pub async fn reserve_name(&self, target: &AgentRef, name: &str) -> TalosResult<AgentNameClaim> {
        let name = name.trim();
        let mut transaction = self.storage.begin_transaction().await?;
        if let Err(error) = Self::check_name(
            transaction.as_mut(),
            &target.node_id,
            &target.agent_id,
            name,
        )
        .await
        {
            transaction.rollback().await?;
            return Err(error);
        }
        let inserted = transaction
            .execute(
                "INSERT INTO agent_bindings(name_key,node_id,agent_id,system,retired,created_at,pending,lease_token_hash)
                 SELECT lower(?),?,?,0,0,0,1,lease_token_hash FROM agent_nodes WHERE node_id=? AND revoked=0
                 ON CONFLICT(node_id,agent_id,name_key) WHERE pending=1 DO NOTHING",
                &[name, &target.node_id, &target.agent_id, &target.node_id],
            )
            .await?;
        let claim = if inserted == 1 {
            AgentNameClaim::New
        } else {
            let updated = transaction
                .execute(
                    "UPDATE agent_bindings
                     SET lease_token_hash=(SELECT lease_token_hash FROM agent_nodes WHERE node_id=?)
                     WHERE pending=1 AND name_key=lower(?) AND node_id=? AND agent_id=?
                       AND EXISTS(SELECT 1 FROM agent_nodes n WHERE n.node_id=agent_bindings.node_id AND n.revoked=0)",
                    &[&target.node_id, name, &target.node_id, &target.agent_id],
                )
                .await?;
            if updated != 1 {
                transaction.rollback().await?;
                return Err(TalosError::authorization_denied());
            }
            AgentNameClaim::Existing
        };
        transaction.commit().await?;
        Ok(claim)
    }

    /// Release a new claim after its Worker has confirmed rejection.
    /// Callers retain the same Computer inventory guard as for reservation.
    pub async fn release_name(&self, target: &AgentRef, name: &str) -> TalosResult<()> {
        self.storage
            .execute(
                "DELETE FROM agent_bindings
                 WHERE pending=1 AND name_key=lower(?) AND node_id=? AND agent_id=?",
                &[name.trim(), &target.node_id, &target.agent_id],
            )
            .await?;
        Ok(())
    }

    /// A matching observation covers the name of a committed write. A replacement
    /// Worker connection drains the earlier registration before sending inventory.
    /// Embedded writes and snapshots serialize under the local inventory guard.
    pub(super) async fn reconcile_name_reservations(
        transaction: &mut dyn StorageTransaction,
        node_id: &str,
    ) -> TalosResult<()> {
        transaction
            .execute(
                "DELETE FROM agent_bindings AS r WHERE r.pending=1 AND r.node_id=? AND (
                     EXISTS (
                         SELECT 1 FROM agent_nodes n WHERE n.node_id=r.node_id
                           AND (n.mode='embedded' OR n.lease_token_hash IS NOT r.lease_token_hash)
                     ) OR EXISTS (
                         SELECT 1 FROM agent_bindings a
                         WHERE a.node_id=r.node_id AND a.agent_id=r.agent_id
                           AND a.pending=0 AND a.retired=0 AND a.system=0 AND a.name_key=r.name_key
                     )
                 )",
                &[node_id],
            )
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
                "DELETE FROM agent_bindings
                 WHERE pending=1 AND name_key=lower(?) AND node_id=? AND agent_id=?",
                &[name.trim(), &target.node_id, &target.agent_id],
            )
            .await?;
        Ok(())
    }
}
