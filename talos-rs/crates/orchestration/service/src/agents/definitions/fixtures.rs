//! Exercise the runtime without installing a product service.
use super::*;
impl AgentDefinitions {
    pub fn test_binding(id: &str, session: Option<&str>, enabled: bool) -> AgentDefinition {
        AgentDefinition {
            id: id.into(),
            name: format!("Agent {id}"),
            description: String::new(),
            conversation_session_id: session.map(str::to_owned),
            enabled,
            revision: 1,
            provider: AgentProviderConfig::default(),
            workspace_scope: AgentWorkspaceScope::User,
        }
    }

    pub fn install_test_binding(&self, entry: AgentDefinition) {
        self.prepare_binding(entry, &self.snapshot())
            .unwrap()
            .1
            .publish();
    }

    pub fn create_test_agent(
        &self,
        params: AgentDefinitionCreateParams,
    ) -> AgentFuture<'_, TalosResult<AgentDefinitionInfo>> {
        Box::pin(async move {
            let _guard = self.begin_change().await;
            let (info, plan) = self.prepare_create(params)?;
            plan.publish();
            Ok(info)
        })
    }

    pub async fn delete_test_agent(&self, params: AgentDefinitionDeleteParams) -> TalosResult<()> {
        let guard = self.begin_change().await;
        let id = params.agent_id.clone();
        let plan = self.prepare_delete(params).await?;
        plan.publish();
        drop(guard);
        self.await_removal(&id).await
    }
}
