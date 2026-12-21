//! Node-owned journal reads retain authorization independently of Agent deployment lifetime.
use super::*;
impl AgentHarnessRpcAdapter {
    pub(super) fn history_context(
        &self,
        auth: Option<pb::NodeAuth>,
        context: Option<pb::SessionContext>,
        caller: Option<&pb::CoordinatorCallContext>,
    ) -> TalosResult<agent_protocol::AgentSessionContext> {
        let session = if self.execution.environment.is_none() {
            let (_, session) = self.session_context(auth, context)?;
            self.execution.harness(&session.agent_id)?;
            session
        } else {
            let lease = self.execution.authorize(&node_pb::decode_auth(auth)?)?;
            let context = context.ok_or_else(invalid_request)?;
            if context.agent_id.is_empty()
                || context.session_id.is_empty()
                || context.workspace_id.is_empty()
                || context.user_id.is_empty()
            {
                return Err(invalid_request());
            }
            let session = agent_protocol::AgentSessionContext::from_saved_ids(
                context.agent_id,
                context.session_id,
                context.workspace_id,
                context.user_id,
            );
            self.execution
                .session_gate
                .check_owner(&session, lease.account())?;
            session
        };
        self.coordinator_id(caller, &session)?;
        Ok(session)
    }
    pub(super) async fn history_events(
        &self,
        params: agent_protocol::AgentSessionEventsParams,
    ) -> TalosResult<agent_protocol::AgentSessionEventsResult> {
        match &self.execution.environment {
            Some(environment) => environment.read_session_events(params).await,
            None => {
                self.execution
                    .harness(&params.session.agent_id)?
                    .read_session_events(params)
                    .await
            }
        }
    }
    pub(super) async fn history_payload(
        &self,
        params: agent_protocol::AgentExecutionPayloadParams,
    ) -> TalosResult<agent_protocol::AgentExecutionPayloadResult> {
        match &self.execution.environment {
            Some(environment) => environment.read_execution_payload(params).await,
            None => {
                self.execution
                    .harness(&params.session.agent_id)?
                    .read_execution_payload(params)
                    .await
            }
        }
    }
}
