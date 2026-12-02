use std::time::Duration;

use talos_agent_api::AgentInterruptOutcome;

use super::Harness;
use crate::{
    AgentAdmission, AgentContext, AgentFuture, AgentHarness, AgentInputParams,
    AgentInterruptParams, AgentProvider, AgentResult, AgentRunExecution, AgentRunParams,
    AgentSessionContext,
};

impl<P> AgentHarness for Harness<P>
where
    P: AgentProvider,
{
    fn manage_native_session(
        &self,
        params: agent_protocol::AgentNativeSessionParams,
    ) -> AgentFuture<'_, AgentResult<talos_agent_api::AgentNativeSessionResult>> {
        Box::pin(Harness::manage_native_session(self, params))
    }

    fn respond_session_activity(
        &self,
        context: AgentSessionContext,
        generation: u64,
        action_id: String,
        response: talos_types::UserActionResponse,
    ) -> AgentFuture<'_, AgentResult<()>> {
        Box::pin(async move {
            self.validate_agent_id(&context.agent_id)?;
            self.inner
                .execution_store
                .activity_response_action(&context, generation, &action_id, &response)
                .await?;
            let cached = self
                .inner
                .sessions
                .get(&context.session_id)
                .ok_or_else(|| {
                    talos_error::TalosError::new(
                        talos_error::ErrorCode::ServiceUnavailable,
                        "The external Agent interaction connection is unavailable",
                    )
                })?;
            if cached.context != context {
                return Err(talos_error::TalosError::new(
                    talos_error::ErrorCode::PermissionDenied,
                    "Session activity binding does not match the authorized scope",
                ));
            }
            let session = cached.session.clone();
            drop(cached);
            crate::AgentSession::respond_activity(session.as_ref(), action_id, response).await
        })
    }

    fn cancel_session_activity(
        &self,
        context: AgentSessionContext,
        generation: u64,
        target: talos_agent_api::AgentActivityTarget,
    ) -> AgentFuture<'_, AgentResult<()>> {
        Box::pin(async move {
            self.validate_agent_id(&context.agent_id)?;
            self.inner
                .execution_store
                .activity_cancel_target(&context, generation, &target)
                .await?;
            let cached = self
                .inner
                .sessions
                .get(&context.session_id)
                .ok_or_else(|| {
                    talos_error::TalosError::new(
                        talos_error::ErrorCode::ServiceUnavailable,
                        "The external Agent activity connection is unavailable",
                    )
                })?;
            if cached.context != context {
                return Err(talos_error::TalosError::new(
                    talos_error::ErrorCode::PermissionDenied,
                    "Session activity binding does not match the authorized scope",
                ));
            }
            let session = cached.session.clone();
            drop(cached);
            crate::AgentSession::cancel_activity(session.as_ref(), target).await
        })
    }

    fn start(&self, params: AgentRunParams) -> AgentFuture<'_, AgentResult<AgentRunExecution>> {
        Box::pin(Harness::start(self, params))
    }

    fn submit_input(
        &self,
        params: AgentInputParams,
    ) -> AgentFuture<'_, AgentResult<AgentAdmission>> {
        Box::pin(Harness::submit_input(self, params))
    }

    fn interrupt(
        &self,
        params: AgentInterruptParams,
    ) -> AgentFuture<'_, AgentResult<AgentInterruptOutcome>> {
        Box::pin(Harness::interrupt(self, params))
    }

    fn compact_session(
        &self,
        context: AgentContext,
    ) -> AgentFuture<'_, AgentResult<AgentRunExecution>> {
        Box::pin(Harness::compact_session(self, context))
    }

    fn clear_session(
        &self,
        params: AgentSessionContext,
        _expected_history_cursor: talos_types::SessionHistoryCursor,
    ) -> AgentFuture<'_, AgentResult<()>> {
        Box::pin(Harness::clear_session(self, params))
    }

    fn close_session(
        &self,
        params: AgentSessionContext,
        _expected_history_cursor: talos_types::SessionHistoryCursor,
    ) -> AgentFuture<'_, AgentResult<()>> {
        Box::pin(Harness::close_session(self, params))
    }

    fn stop_execution(&self, timeout: Duration) -> AgentFuture<'_, AgentResult<()>> {
        Box::pin(Harness::stop_execution(self, timeout))
    }

    fn shutdown(&self, timeout: Duration) -> AgentFuture<'_, AgentResult<()>> {
        Box::pin(Harness::shutdown(self, timeout))
    }
}
