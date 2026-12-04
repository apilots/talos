use super::{not_found, unauthenticated, AgentNodeService};
use agent_protocol::{Deployment, WorkerEnvironmentContext};
use talos_coordinator::AgentCoordinator;
use talos_error::{ErrorCode, TalosError, TalosResult};

impl AgentNodeService {
    /// Refresh the current registration's authorized catalog and routing snapshot.
    /// Callers hold the Computer's lifecycle guard from before reading the Worker
    /// through publication, so the read cannot overtake a management save.
    pub async fn refresh_agent_inventory_locked(
        &self,
        coordinator: &dyn AgentCoordinator,
        node_id: &str,
    ) -> TalosResult<()> {
        let catalog = self.agent_catalog.as_ref().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Agent catalog projection is unavailable.",
            )
        })?;
        let record = self.store.get(node_id).await?.ok_or_else(not_found)?;
        let user_id = record.owner_user_id.ok_or_else(unauthenticated)?;
        let inventory = coordinator
            .refresh_worker_inventory(
                node_id,
                WorkerEnvironmentContext {
                    user_id,
                    username: None,
                    workspace_id: None,
                },
            )
            .await?;
        catalog.observe(node_id, &inventory).await?;
        self.current
            .lock()
            .await
            .get_mut(node_id)
            .ok_or_else(unauthenticated)?
            .deployments = inventory
            .into_iter()
            .map(|definition| Deployment {
                agent_id: definition.agent_id,
            })
            .collect();
        Ok(())
    }
}
