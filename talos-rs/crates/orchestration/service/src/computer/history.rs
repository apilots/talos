//! Access the local store and validate history requests against the current binding.
use super::manager::Manager;
use talos_error::{ErrorCode, TalosError, TalosResult};
impl Manager {
    pub(super) fn execution_store(&self) -> TalosResult<&talos_store::SqliteExecutionStore> {
        self.store.as_deref().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Execution history is unavailable.",
            )
        })
    }
    pub(super) async fn history_scope(
        &self,
        requested: agent_protocol::AgentSessionContext,
    ) -> TalosResult<agent_protocol::AgentSessionContext> {
        if requested
            .bound_agent_id
            .as_deref()
            .is_some_and(str::is_empty)
            || requested.session_id.is_empty()
            || requested.workspace.user_id.is_empty()
            || requested.workspace.workspace_id.is_empty()
        {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Execution history requires a complete Session identity.",
            ));
        }
        Ok(self
            .execution_store()?
            .saved_session(&requested)
            .await?
            .unwrap_or(requested))
    }
}
