use super::*;
use talos_storage::StorageTransaction;

/// Outcome of reserving a name before sending an executable definition write.
#[derive(Debug, PartialEq, Eq)]
pub enum AgentNameReservation {
    Reserved,
    Occupied,
    /// Refresh this Computer's authoritative inventory before retrying the claim.
    Pending {
        node_id: String,
    },
}

impl StorageAgentMetadataStore {
    /// Check committed observations and claim the name in one write transaction.
    /// The caller owns the target Computer's inventory guard until publication or recovery.
    pub async fn reserve_name(
        &self,
        target: &AgentRef,
        name: &str,
    ) -> TalosResult<AgentNameReservation> {
        let name = name.trim();
        let mut transaction = self.storage.begin_transaction().await?;
        let conflicting = transaction
            .query(
                "SELECT a.node_id, 1 AS observed
                 FROM agent_definition_observations a JOIN agent_nodes n ON n.node_id=a.node_id
                 WHERE a.retired=0 AND a.system=0 AND lower(a.name)=lower(?)
                   AND NOT (a.node_id=? AND a.agent_id=?)
                 UNION ALL
                 SELECT node_id, 0 AS observed FROM agent_name_reservations
                 WHERE name_key=lower(?) AND NOT (node_id=? AND agent_id=?)
                 ORDER BY observed DESC LIMIT 1",
                &[
                    name,
                    &target.node_id,
                    &target.agent_id,
                    name,
                    &target.node_id,
                    &target.agent_id,
                ],
            )
            .await?;
        if let Some(row) = conflicting.first() {
            let result = if number(row, "observed")? == 1 {
                AgentNameReservation::Occupied
            } else {
                AgentNameReservation::Pending {
                    node_id: text(row, "node_id")?,
                }
            };
            transaction.rollback().await?;
            return Ok(result);
        }
        transaction
            .execute(
                "INSERT INTO agent_name_reservations(name_key,node_id,agent_id)
                 VALUES(lower(?),?,?) ON CONFLICT(name_key) DO NOTHING",
                &[name, &target.node_id, &target.agent_id],
            )
            .await?;
        transaction.commit().await?;
        Ok(AgentNameReservation::Reserved)
    }

    /// The caller has replaced inventory with a Worker snapshot taken after all
    /// earlier definition writes for this Computer settled. Committed names now
    /// live in the observation rows, and abandoned writes need no reservation.
    pub(super) async fn reconcile_name_reservations(
        transaction: &mut dyn StorageTransaction,
        node_id: &str,
    ) -> TalosResult<()> {
        transaction
            .execute(
                "DELETE FROM agent_name_reservations WHERE node_id=?",
                &[node_id],
            )
            .await?;
        Ok(())
    }

    /// Publish an individual confirmed mutation and clear its pending claims
    /// in the same transaction. Other Agents' claims survive this publication.
    pub(super) async fn clear_name_reservations(
        transaction: &mut dyn StorageTransaction,
        target: &AgentRef,
    ) -> TalosResult<()> {
        transaction
            .execute(
                "DELETE FROM agent_name_reservations WHERE node_id=? AND agent_id=?",
                &[&target.node_id, &target.agent_id],
            )
            .await?;
        Ok(())
    }
}
