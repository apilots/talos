use super::TalosService;
use crate::Actor;
use agent_protocol::NodeEnvironment;
use std::sync::Arc;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::LOCAL_COMPUTER_ID;
use tokio::sync::OwnedRwLockWriteGuard;

impl TalosService {
    /// Refresh the local Worker's catalog at startup and after deployment changes.
    /// The local Worker reads installation-wide definitions, independent of account metadata.
    pub async fn refresh_local_agent_inventory(&self) -> TalosResult<()> {
        let _inventory = self.lock_agent_inventory(LOCAL_COMPUTER_ID).await;
        self.refresh_agent_inventory_locked(LOCAL_COMPUTER_ID).await
    }

    pub(super) async fn lock_agent_inventory(&self, node_id: &str) -> OwnedRwLockWriteGuard<()> {
        self.execution_gate.for_key(node_id).write_owned().await
    }

    pub(super) async fn refresh_agent_inventory_locked(&self, node_id: &str) -> TalosResult<()> {
        let coordinator = self.access.coordinator();
        if node_id != LOCAL_COMPUTER_ID {
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Remote Agent inventory is not available in single-node mode.",
            ));
        }
        let inventory = coordinator
            .refresh_node_inventory(
                node_id,
                crate::access::worker_environment_context(&Actor::auth_disabled()),
            )
            .await?;
        self.agent_metadata_store()?
            .observe(node_id, &inventory)
            .await
    }

    /// Take the lifecycle guard before resolving the endpoint and keep it
    /// through the Worker write and local publication so an earlier full
    /// snapshot cannot overwrite the update.
    pub(super) async fn active_agent_environment(
        &self,
        actor: &Actor,
        node_id: &str,
    ) -> TalosResult<(OwnedRwLockWriteGuard<()>, Arc<dyn NodeEnvironment>)> {
        let inventory = self.lock_agent_inventory(node_id).await;
        let environment = self
            .access
            .coordinator()
            .node_environment(node_id, &actor.user_id)
            .await?;
        Ok((inventory, environment))
    }
}
