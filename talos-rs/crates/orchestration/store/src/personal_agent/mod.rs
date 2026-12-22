//! Agent bindings and name claims.
use agent_protocol::AgentDefinitionObservation;
use std::sync::Arc;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_storage::{Storage, StorageTransaction};
use talos_types::AgentRef;

mod catalog;
pub use catalog::AgentCatalogParams;
#[cfg(test)]
#[path = "names_tests.rs"]
mod name_tests;
mod names;
pub use names::AgentNameClaim;

pub struct StorageAgentMetadataStore {
    storage: Arc<dyn Storage>,
}

impl StorageAgentMetadataStore {
    pub fn new(storage: Arc<dyn Storage>) -> Self {
        Self { storage }
    }

    pub async fn save_binding(
        &self,
        target: &AgentRef,
        definition: &AgentDefinitionObservation,
    ) -> TalosResult<()> {
        if definition.agent_id != target.agent_id {
            return Err(TalosError::internal(
                "Worker returned an unexpected Agent identity.",
            ));
        }
        let now = chrono::Utc::now().timestamp().to_string();
        let mut transaction = self.storage.begin_transaction().await?;
        if let Err(error) =
            upsert_observation(transaction.as_mut(), &target.node_id, definition, &now).await
        {
            transaction.rollback().await?;
            return Err(error);
        }
        Self::clear_name_reservation(transaction.as_mut(), target, &definition.name).await?;
        transaction.commit().await
    }

    /// Retire one confirmed Worker deletion while retaining its historical metadata.
    pub async fn retire_definition(&self, target: &AgentRef) -> TalosResult<()> {
        let mut transaction = self.storage.begin_transaction().await?;
        transaction
            .execute(
                "UPDATE agents SET retired=1,name_key='' WHERE pending=0 AND user_id='' AND node_id=? AND agent_id=?",
                &[&target.node_id, &target.agent_id],
            )
            .await?;
        transaction
            .execute(
                "DELETE FROM agents WHERE pending=1 AND node_id=? AND agent_id=?",
                &[&target.node_id, &target.agent_id],
            )
            .await?;
        transaction.commit().await
    }

    /// Replace one authorized snapshot. Callers must acquire the inventory guard
    /// before reading the Worker and retain it through this commit.
    pub async fn observe(
        &self,
        node_id: &str,
        definitions: &[AgentDefinitionObservation],
    ) -> TalosResult<()> {
        let now = chrono::Utc::now().timestamp().to_string();
        let mut transaction = self.storage.begin_transaction().await?;
        transaction
            .execute(
                "UPDATE agents SET retired=1,name_key='' WHERE pending=0 AND user_id='' AND node_id=?",
                &[node_id],
            )
            .await?;
        for value in definitions {
            if let Err(error) = upsert_observation(transaction.as_mut(), node_id, value, &now).await
            {
                transaction.rollback().await?;
                return Err(error);
            }
        }
        Self::reconcile_name_reservations(transaction.as_mut(), node_id).await?;
        transaction.commit().await
    }
}

async fn upsert_observation(
    transaction: &mut dyn StorageTransaction,
    node_id: &str,
    value: &AgentDefinitionObservation,
    now: &str,
) -> TalosResult<()> {
    if !value.system {
        StorageAgentMetadataStore::check_name(
            transaction,
            node_id,
            &value.agent_id,
            value.name.trim(),
        )
        .await?;
    }
    let updated = transaction
        .execute(
            "INSERT INTO agents(node_id,agent_id,user_id,conversation_session_id,name_key,system,retired,created_at)
             SELECT ?,?,'',?,lower(?),?,0,? FROM agent_nodes WHERE node_id=? AND revoked=0
             ON CONFLICT(node_id,agent_id,user_id) WHERE pending=0 DO UPDATE SET conversation_session_id=excluded.conversation_session_id,
               name_key=excluded.name_key,system=excluded.system,retired=0",
            &[node_id,&value.agent_id,value.conversation_session_id.as_deref().unwrap_or(""),
              if value.system { "" } else { value.name.trim() },if value.system {"1"} else {"0"},now,node_id],
        )
        .await?;
    if updated != 1 {
        return Err(TalosError::authorization_denied());
    }
    Ok(())
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
