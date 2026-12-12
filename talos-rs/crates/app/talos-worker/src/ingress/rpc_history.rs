//! Node-owned journal reads retain authorization independently of Agent deployment lifetime.
use super::*;
impl AgentHarnessRpcAdapter {
    pub(super) async fn fork_session_history_typed(
        &self,
        params: agent_protocol::AgentSessionForkParams,
    ) -> TalosResult<i64> {
        let _target_ownership = self.session_owner.pin(&params.target.session_id)?;
        self.harness(&params.source.agent_id)?
            .fork_session_history(params)
            .await
    }

    pub(super) fn history_context(
        &self,
        auth: Option<pb::NodeAuth>,
        context: Option<pb::SessionContext>,
    ) -> TalosResult<agent_protocol::AgentSessionContext> {
        if self.environment.is_none() {
            return self.state_context(auth, context);
        }
        self.authorize(&node_pb::decode_auth(auth)?)?;
        let context = context.ok_or_else(invalid_request)?;
        if context.agent_id.is_empty()
            || context.session_id.is_empty()
            || context.workspace_id.is_empty()
            || context.user_id.is_empty()
        {
            return Err(invalid_request());
        }
        Ok(agent_protocol::AgentSessionContext {
            agent_id: context.agent_id,
            session_id: context.session_id,
            workspace: talos_config::EffectiveWorkspace {
                workspace_id: context.workspace_id,
                user_id: context.user_id,
                root: Default::default(),
            },
            definition: None,
        })
    }
    pub(super) async fn history_events(
        &self,
        params: agent_protocol::AgentSessionEventsParams,
    ) -> TalosResult<agent_protocol::AgentSessionEventsResult> {
        match &self.environment {
            Some(environment) => environment.read_session_events(params).await,
            None => {
                self.harness(&params.session.agent_id)?
                    .read_session_events(params)
                    .await
            }
        }
    }
    pub(super) async fn history_payload(
        &self,
        params: agent_protocol::AgentExecutionPayloadParams,
    ) -> TalosResult<agent_protocol::AgentExecutionPayloadResult> {
        match &self.environment {
            Some(environment) => environment.read_execution_payload(params).await,
            None => {
                self.harness(&params.session.agent_id)?
                    .read_execution_payload(params)
                    .await
            }
        }
    }
    pub(super) async fn history_state(
        &self,
        session: agent_protocol::AgentSessionContext,
    ) -> TalosResult<Option<agent_protocol::SessionExecutionState>> {
        match &self.environment {
            Some(environment) => environment.read_session_execution_state(session).await,
            None => {
                self.harness(&session.agent_id)?
                    .read_session_execution_state(session)
                    .await
            }
        }
    }
}
