use super::*;
use agent_protocol::AgentSessionContext;
use talos_tools::{AutomationControl, AutomationControlFuture};

pub(crate) struct ModelControl {
    pub(crate) host: Weak<dyn crate::turns::LocalExecutionPort>,
    pub(crate) session: AgentSessionContext,
    pub(crate) owner: Option<String>,
}
impl AutomationControl for ModelControl {
    fn execute(&self, request: AutomationModelRequest) -> AutomationControlFuture<'_> {
        Box::pin(async move {
            let host = self
                .host
                .upgrade()
                .filter(|h| !h.is_finished())
                .ok_or_else(TalosError::authorization_denied)?;
            let automation = host.session_automation()?;
            automation
                .execute_model(&self.session, self.owner.as_deref(), request)
                .await
        })
    }
}

impl SessionAutomationService {
    pub(crate) async fn execute_model(
        &self,
        session: &AgentSessionContext,
        owner: Option<&str>,
        request: AutomationModelRequest,
    ) -> TalosResult<AutomationControlResult> {
        let caller = &request.caller;
        if session.provider_kind != caller.provider_kind
            || session.bound_agent_id != caller.bound_agent_id
            || session.session_id != caller.session_id
        {
            return Err(TalosError::authorization_denied());
        }
        let peer = self.turns.core.active_caller_peer(session, caller)?;
        let binding = self.turns.core.child_parent(session, &peer)?;
        let context = binding.context();
        let owner = owner.ok_or_else(TalosError::authorization_denied)?;
        self.store
            .register_session(owner, context, binding.owner.is_some(), &peer)
            .await?;
        let result = self
            .execute(
                context,
                request.action,
                AutomationCaller::Model {
                    caller,
                    call_id: &request.call_id,
                },
            )
            .await?;
        self.turns.queue.notify(&caller.session_id);
        Ok(result)
    }
}
