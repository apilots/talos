use super::*;

impl AgentHarnessRpcAdapter {
    pub(super) fn coordinator_id<'a>(
        &self,
        caller: Option<&'a pb::CoordinatorCallContext>,
        session: &agent_protocol::AgentSessionContext,
    ) -> TalosResult<&'a str> {
        let caller = caller.ok_or_else(invalid_request)?;
        let scope = caller.session.as_ref().ok_or_else(invalid_request)?;
        if uuid::Uuid::parse_str(&caller.coordinator_id).is_err()
            || scope.session_id != session.session_id
            || scope.agent_id != session.agent_id
            || scope.workspace_id != session.workspace.workspace_id
            || scope.user_id != session.workspace.user_id
        {
            return Err(invalid_request());
        }
        Ok(&caller.coordinator_id)
    }
    pub(super) fn state_context(
        &self,
        auth: Option<pb::NodeAuth>,
        session: Option<pb::SessionContext>,
    ) -> TalosResult<agent_protocol::AgentSessionContext> {
        let auth = node_pb::decode_auth(auth)?;
        self.execution.authorize(&auth)?;
        let session = harness_pb::decode_session_context(
            session,
            &self.execution.config.read().expect("Worker config lock"),
        )?;
        self.execution.harness(&session.agent_id)?;
        Ok(session)
    }
    pub(super) async fn read_execution_state(
        &self,
        request: pb::ReadSessionExecutionStateRequest,
    ) -> TalosResult<agent_protocol::SessionExecutionState> {
        let session = self.history_context(request.auth, request.params)?;
        self.coordinator_id(request.caller.as_ref(), &session)?;
        self.execution.durable_state(&session).await
    }
}
