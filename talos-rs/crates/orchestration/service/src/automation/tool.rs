use super::*;
use agent_protocol::AgentSessionContext;
use talos_tools::{AutomationControl, AutomationControlFuture};

pub(crate) struct ModelControl {
    pub(crate) attachment: crate::turns::ExecutionAttachment,
    pub(crate) session: AgentSessionContext,
    pub(crate) owner: Option<String>,
}
impl AutomationControl for ModelControl {
    fn execute(&self, request: AutomationModelRequest) -> AutomationControlFuture<'_> {
        Box::pin(async move {
            let automation = self.attachment.session_automation()?;
            let caller = &request.caller;
            let binding = automation
                .turns
                .automation_tool_binding(&self.session, caller)?;
            let context = binding.context();
            let owner = self
                .owner
                .as_deref()
                .ok_or_else(TalosError::authorization_denied)?;
            automation
                .store
                .register_session(owner, context, binding.owner.is_some(), &binding.peer)
                .await?;
            let result = automation
                .execute(
                    context,
                    request.action,
                    AutomationCaller::Model {
                        caller,
                        call_id: &request.call_id,
                    },
                )
                .await?;
            automation.turns.automation_changed(&caller.session_id);
            Ok(result)
        })
    }
}
