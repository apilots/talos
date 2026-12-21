//! Access the local store and validate history requests against the current binding.
use super::*;
impl Manager {
    pub(super) fn execution_store(&self) -> TalosResult<&talos_agent_store::WorkerExecutionStore> {
        self.store.as_deref().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Worker execution history is unavailable.",
            )
        })
    }
    pub(super) async fn history_scope(
        &self,
        requested: agent_protocol::AgentSessionContext,
    ) -> TalosResult<agent_protocol::AgentSessionContext> {
        if requested.agent_id.is_empty()
            || requested.session_id.is_empty()
            || requested.workspace.user_id.is_empty()
            || requested.workspace.workspace_id.is_empty()
        {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Worker history requires a complete Session identity.",
            ));
        }
        Ok(self
            .execution_store()?
            .saved_session(&requested)
            .await?
            .unwrap_or(requested))
    }
}
