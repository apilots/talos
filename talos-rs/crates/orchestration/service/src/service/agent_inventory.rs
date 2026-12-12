use super::TalosService;
use crate::Actor;
use agent_protocol::WorkerEnvironment;
use std::sync::Arc;
use talos_error::TalosResult;
#[cfg(not(feature = "control-plane"))]
use talos_error::{ErrorCode, TalosError};
use tokio::sync::{OwnedRwLockReadGuard, OwnedRwLockWriteGuard};

impl TalosService {
    /// Refresh the embedded Worker's catalog at startup and after deployment changes.
    /// The local Worker reads installation-wide definitions, independent of account metadata.
    pub async fn refresh_embedded_agent_inventory(&self) -> TalosResult<()> {
        let _inventory = self.lock_agent_inventory("embedded").await;
        self.refresh_agent_inventory_locked("embedded").await
    }

    pub(super) async fn lock_agent_inventory(&self, node_id: &str) -> OwnedRwLockWriteGuard<()> {
        #[cfg(feature = "control-plane")]
        if let Ok(server) = self.nodes.server() {
            return server.lock_lifecycle(node_id).await;
        }
        self.execution_gate.for_node(node_id).write_owned().await
    }

    pub(super) async fn refresh_agent_inventory_locked(&self, node_id: &str) -> TalosResult<()> {
        let coordinator = self.access.coordinator();
        if node_id != "embedded" {
            #[cfg(feature = "control-plane")]
            return self
                .nodes
                .server()?
                .refresh_agent_inventory_locked(coordinator, node_id)
                .await;
            #[cfg(not(feature = "control-plane"))]
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Remote Agent inventory requires the Server control plane.",
            ));
        }
        let inventory = coordinator
            .refresh_worker_inventory(
                node_id,
                crate::access::worker_environment_context(&Actor::auth_disabled()),
            )
            .await?;
        self.agent_metadata_store()?
            .observe(node_id, &inventory)
            .await
    }

    /// Managed wake must finish before taking the lifecycle guard. Resolve the
    /// endpoint under that guard, then keep it through the Worker write and local
    /// publication so an earlier full snapshot cannot overwrite the update.
    pub(super) async fn active_agent_environment(
        &self,
        actor: &Actor,
        computer_id: &str,
        metadata_node_id: &str,
    ) -> TalosResult<(
        Option<OwnedRwLockReadGuard<()>>,
        OwnedRwLockWriteGuard<()>,
        Arc<dyn WorkerEnvironment>,
    )> {
        let (node, _) = self
            .read_computer_with_metadata_node(actor, computer_id)
            .await?;
        let admission = self.nodes.acquire_managed_worker(actor, &node).await?;
        let inventory = self.lock_agent_inventory(metadata_node_id).await;
        let environment = self
            .access
            .coordinator()
            .worker_environment(&node, &actor.user_id)
            .await?;
        Ok((admission, inventory, environment))
    }
}
