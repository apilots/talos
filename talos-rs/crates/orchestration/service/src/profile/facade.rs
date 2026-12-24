use crate::{Actor, ServiceResult, TalosService};

impl TalosService {
    /// Reads the authenticated user's Profile usage view.
    pub async fn read_profile(
        &self,
        actor: &Actor,
    ) -> ServiceResult<talos_types::ProfileReadResponse> {
        self.read_computer_profile(actor, talos_types::ProfileReadRequest::default())
            .await
    }

    pub async fn read_computer_profile(
        &self,
        actor: &Actor,
        request: talos_types::ProfileReadRequest,
    ) -> ServiceResult<talos_types::ProfileReadResponse> {
        let node = self
            .connect_selected_computer(
                actor,
                request
                    .node_id
                    .as_deref()
                    .unwrap_or(talos_types::LOCAL_COMPUTER_ID),
            )
            .await?;
        let environment = self.access.local_environment(actor, &node).await?;
        environment
            .read_profile(
                agent_protocol::EnvironmentContext {
                    user_id: actor.user_id.clone(),
                    username: actor.username.clone(),
                    workspace_id: None,
                },
                agent_protocol::ProfileRequest {},
            )
            .await
    }

    /// Run bounded retention on an already running Computer without waking it.
    pub(crate) async fn retain_local_profile(
        &self,
        target: &talos_store::node::NodeRecord,
        request: agent_protocol::ProfileRetentionRequest,
    ) -> ServiceResult<Option<u64>> {
        let node = target.node_id.as_str();
        if node != talos_types::LOCAL_COMPUTER_ID
            || target.mode() != talos_types::NodeMode::Local
            || target.status != talos_types::NodeStatus::Enabled
        {
            return Ok(None);
        }
        let actor = target
            .owner_user_id
            .as_deref()
            .map(Actor::regular)
            .unwrap_or_else(Actor::auth_disabled);
        let environment = self.access.local_environment(&actor, node).await?;
        let result = environment
            .retain_profile(crate::access::environment_context(&actor), request)
            .await?;
        Ok(Some(result.deleted))
    }
}
