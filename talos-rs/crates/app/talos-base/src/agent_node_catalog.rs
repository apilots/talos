//! Refresh uses one lifecycle owner and reads the Worker after taking that guard.
use super::*;
use agent_protocol::WorkerEnvironment;

impl RemoteNodePublisher {
    pub(crate) async fn refresh_inventory(
        &self,
        nodes: &AgentNodeService,
        node_id: &str,
    ) -> TalosResult<()> {
        let _lifecycle = nodes.lock_lifecycle(node_id).await;
        self.refresh_inventory_locked(nodes, node_id).await
    }
    async fn refresh_inventory_locked(
        &self,
        nodes: &AgentNodeService,
        node_id: &str,
    ) -> TalosResult<()> {
        let context = nodes.agent_inventory_context(node_id).await?;
        let environment = self
            .connections
            .lock()
            .await
            .get(node_id)
            .cloned()
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::ServiceUnavailable,
                    "Worker connection is unavailable.",
                )
            })?;
        let snapshot = environment
            .list_agent_definitions(context, agent_protocol::AgentDefinitionListParams {})
            .await?;
        let agents = snapshot
            .data
            .iter()
            .map(|definition| {
                let harness = environment
                    .harness(definition.agent_id.clone())
                    .with_coordinator_id(self.coordinator_id.clone())?;
                Ok((
                    definition.agent_id.clone(),
                    Arc::new(harness) as Arc<dyn agent_protocol::AgentHarness>,
                ))
            })
            .collect::<TalosResult<Vec<_>>>()?;
        self.coordinator
            .replace_remote_node(node_id.to_owned(), agents, environment)
            .await?;
        let observations = snapshot
            .data
            .iter()
            .map(agent_protocol::AgentDefinitionObservation::from)
            .collect::<Vec<_>>();
        nodes.observe_agent_inventory(node_id, &observations).await
    }
}
impl NodeControlRpc {
    pub(super) async fn refresh_agent_inventory_request(
        &self,
        request: pb::PublishAgentDefinitionsRequest,
    ) -> TalosResult<()> {
        let auth = node_pb::decode_auth(request.auth)?;
        node_pb::require_empty(request.params)?;
        let _lifecycle = self.nodes.lock_lifecycle(&auth.node_id).await;
        self.nodes.authenticate_lease(&auth).await?;
        self.remote_publisher
            .refresh_inventory_locked(&self.nodes, &auth.node_id)
            .await
    }
}
