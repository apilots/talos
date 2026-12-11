//! Existing history RPCs do not depend on executable route registration.
use super::*;
use agent_protocol::AgentHarness;

impl AgentEnvironmentClient {
    pub(super) fn history_events(
        &self,
        params: agent_protocol::AgentSessionEventsParams,
    ) -> AgentFuture<'_, TalosResult<agent_protocol::AgentSessionEventsResult>> {
        Box::pin(async move {
            self.harness(params.session.agent_id.clone())
                .read_session_events(params)
                .await
        })
    }
    pub(super) fn history_payload(
        &self,
        params: agent_protocol::AgentExecutionPayloadParams,
    ) -> AgentFuture<'_, TalosResult<agent_protocol::AgentExecutionPayloadResult>> {
        Box::pin(async move {
            self.harness(params.session.agent_id.clone())
                .read_execution_payload(params)
                .await
        })
    }
    pub(super) fn history_state(
        &self,
        session: agent_protocol::AgentSessionContext,
    ) -> AgentFuture<'_, TalosResult<Option<agent_protocol::SessionExecutionState>>> {
        Box::pin(async move {
            self.harness(session.agent_id.clone())
                .read_session_execution_state(session)
                .await
        })
    }
}
