use super::*;
use agent_protocol::AgentSessionContext;
use talos_tools::{AutomationControl, AutomationControlFuture};

pub(crate) struct ModelControl {
    pub(crate) host: Weak<crate::runtime::WorkerRpcHost>,
    pub(crate) session: AgentSessionContext,
    pub(crate) auth: NodeAuth,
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
            let worker = &host.execution;
            let caller = &request.caller;
            if self.session.agent_id != caller.agent_id
                || self.session.session_id != caller.session_id
            {
                return Err(TalosError::authorization_denied());
            }
            let peer = worker.active_caller_peer(&self.session, caller)?;
            let binding = worker.child_parent(&self.auth, &self.session, &peer)?;
            let context = binding.context();
            let policy = worker.automation_service()?;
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
                    worker,
                    &self.auth,
                    context,
                    request.action,
                    AutomationCaller::Model {
                        caller,
                        call_id: &request.call_id,
                    },
                )
                .await?;
            worker.notify_queue(&caller.session_id);
            Ok(result)
        })
    }
}
