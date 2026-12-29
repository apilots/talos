use crate::{Actor, TalosService};
use agent_protocol::NodeEnvironment;
use std::sync::Arc;
use talos_error::TalosResult;
use tokio::sync::OwnedRwLockWriteGuard;

impl TalosService {
    pub(super) async fn lock_agent_inventory(&self, node_id: &str) -> OwnedRwLockWriteGuard<()> {
        self.execution_gate.for_key(node_id).write_owned().await
    }

    /// Serialize mutations with admissions until the committed routes are visible.
    pub(super) async fn active_agent_environment(
        &self,
        actor: &Actor,
        node_id: &str,
    ) -> TalosResult<(OwnedRwLockWriteGuard<()>, Arc<dyn NodeEnvironment>)> {
        let inventory = self.lock_agent_inventory(node_id).await;
        let environment = self.access.local_environment(actor, node_id).await?;
        Ok((inventory, environment))
    }
}
