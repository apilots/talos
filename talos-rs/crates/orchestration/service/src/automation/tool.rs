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
            let execution = host.driver()?;
            let caller = &request.caller;
            if self.session.provider_kind != caller.provider_kind
                || self.session.bound_agent_id != caller.bound_agent_id
                || self.session.session_id != caller.session_id
            {
                return Err(TalosError::authorization_denied());
            }
            let peer = execution.active_caller_peer(&self.session, caller)?;
            let binding = execution.child_parent(&self.session, &peer)?;
            let context = binding.context();
            let policy = execution.automation_service()?;
            let owner = self
                .owner
                .as_deref()
                .ok_or_else(TalosError::authorization_denied)?;
            policy
                .store
                .register_session(owner, context, binding.owner.is_some(), &peer)
                .await?;
            let result = policy
                .execute(
                    &execution,
                    context,
                    request.action,
                    AutomationCaller::Model {
                        caller,
                        call_id: &request.call_id,
                    },
                )
                .await?;
            execution.notify_queue(&caller.session_id);
            Ok(result)
        })
    }
}
