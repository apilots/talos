//! Route configuration to the selected Computer after checking its ownership.
use super::TalosService;
use crate::Actor;
use talos_error::TalosResult;
use talos_types::*;
impl TalosService {
    pub async fn get_config(
        &self,
        actor: &Actor,
        mut request: ConfigGetRequest,
    ) -> TalosResult<ConfigResponse> {
        let node = request.node_id.take();
        let (_admission, environment) = if request.path == ConfigPath::AgentProviders {
            let node = self
                .agent_management_node(actor, node.as_deref().unwrap_or("embedded"))
                .await?;
            let admission = self.nodes.acquire_managed_worker(actor, &node).await?;
            let environment = self
                .access
                .coordinator()
                .worker_environment(&node, &actor.user_id)
                .await?;
            (admission, environment)
        } else {
            self.active_worker_environment(actor, node.as_deref())
                .await?
        };
        environment
            .get_config(crate::access::worker_environment_context(actor), request)
            .await
    }
    pub async fn update_config(
        &self,
        actor: &Actor,
        mut request: ConfigUpdateRequest,
    ) -> TalosResult<ConfigResponse> {
        let node = request
            .node_id
            .take()
            .unwrap_or_else(|| "embedded".to_owned());
        let node = self.resolve_computer_node(actor, &node).await?;
        if matches!(request.value, ConfigValue::AgentProviders { .. }) {
            self.ensure_agent_definition_management(actor, &node)
                .await?;
        }
        let admission = self.nodes.acquire_managed_worker(actor, &node).await?;
        let runtime_update = request.value.requires_runtime_reload();
        let _guard = if runtime_update {
            drop(admission);
            Some(self.execution_gate.for_node(&node).write_owned().await)
        } else {
            None
        };
        let environment = self.worker_environment(actor, Some(&node)).await?;
        environment
            .update_config(crate::access::worker_environment_context(actor), request)
            .await
    }
    pub async fn delete_config(
        &self,
        actor: &Actor,
        mut request: ConfigDeleteRequest,
    ) -> TalosResult<ConfigDeleteResponse> {
        let node = request
            .node_id
            .take()
            .unwrap_or_else(|| "embedded".to_owned());
        let node = self.resolve_computer_node(actor, &node).await?;
        drop(self.nodes.acquire_managed_worker(actor, &node).await?);
        let _guard = self.execution_gate.for_node(&node).write_owned().await;
        let environment = self.worker_environment(actor, Some(&node)).await?;
        environment
            .delete_config(crate::access::worker_environment_context(actor), request)
            .await
    }
    pub async fn reload_config(
        &self,
        actor: &Actor,
        mut request: ConfigReloadRequest,
    ) -> TalosResult<ConfigReloadResponse> {
        let node = request
            .node_id
            .take()
            .unwrap_or_else(|| "embedded".to_owned());
        let node = self.resolve_computer_node(actor, &node).await?;
        drop(self.nodes.acquire_managed_worker(actor, &node).await?);
        let _guard = self.execution_gate.for_node(&node).write_owned().await;
        let environment = self.worker_environment(actor, Some(&node)).await?;
        environment
            .reload_config(crate::access::worker_environment_context(actor), request)
            .await
    }
}
