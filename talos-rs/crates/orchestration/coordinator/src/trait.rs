use std::time::Duration;

use async_trait::async_trait;
use talos_agent::{
    AgentAdmission, AgentContext, AgentInputParams, AgentInterruptParams, AgentRunExecution,
    AgentRunParams, AgentSessionContext,
};
use talos_agent_api::AgentInterruptOutcome;
use talos_error::TalosResult;

use crate::AgentSelectionParams;

/// Single Service-to-Agent orchestration port.
///
/// Implementations resolve one immutable Agent binding and forward the same
/// typed objects to its Harness. They must not construct product Context,
/// persist events, interpret concrete Provider configuration, or expose transport DTOs.
#[async_trait]
pub trait AgentCoordinator: Send + Sync {
    /// Resolve the Agent selected for new Session creation.
    async fn resolve_agent(&self, params: AgentSelectionParams) -> TalosResult<String>;

    /// Validate that one Agent binding is registered.
    async fn ensure_agent(&self, agent_id: &str) -> TalosResult<()>;

    /// Bind a new Session, or validate its parent's pinned execution node.
    async fn select_execution_node(
        &self,
        agent_id: &str,
        user_id: &str,
        preferred_node_id: Option<&str>,
    ) -> TalosResult<String>;

    /// Resolve a node's environment after checking trusted actor ownership and availability.
    /// No Session is required. Omitted product targets are resolved by Service before calling.
    async fn worker_environment(
        &self,
        node_id: &str,
        user_id: &str,
    ) -> TalosResult<std::sync::Arc<dyn agent_protocol::WorkerEnvironment>> {
        let _ = (node_id, user_id);
        Err(talos_error::TalosError::new(
            talos_error::ErrorCode::ServiceUnavailable,
            "Worker environment is unavailable",
        ))
    }

    /// Resolve the Session's pinned execution port for Workspace maintenance.
    /// The caller must use trusted Session context; node ownership and availability are checked here.
    async fn session_harness(
        &self,
        context: &AgentSessionContext,
    ) -> TalosResult<std::sync::Arc<dyn talos_agent::AgentHarness>> {
        let _ = context;
        Err(talos_error::TalosError::internal(
            "Coordinator does not provide Session maintenance",
        ))
    }

    /// Manage native history and configuration through the Session's pinned Worker.
    async fn manage_native_session(
        &self,
        params: agent_protocol::AgentNativeSessionParams,
    ) -> TalosResult<talos_agent_api::AgentNativeSessionResult> {
        self.session_harness(&params.session)
            .await?
            .manage_native_session(params)
            .await
    }

    /// Read the latest Session-owned activity from its pinned Worker.
    async fn read_session_activity(
        &self,
        session: AgentSessionContext,
    ) -> TalosResult<Option<talos_agent_api::AgentSessionActivityEvent>> {
        self.session_harness(&session)
            .await?
            .read_session_activity(session)
            .await
    }

    /// Request cancellation of one activity in the exact observed generation.
    async fn cancel_session_activity(
        &self,
        session: AgentSessionContext,
        generation: u64,
        target: talos_agent_api::AgentActivityTarget,
    ) -> TalosResult<()> {
        self.session_harness(&session)
            .await?
            .cancel_session_activity(session, generation, target)
            .await
    }

    /// Respond to an exact Session-owned action on its pinned Worker.
    async fn respond_session_activity(
        &self,
        session: AgentSessionContext,
        generation: u64,
        action_id: String,
        response: talos_types::UserActionResponse,
    ) -> TalosResult<()> {
        self.session_harness(&session)
            .await?
            .respond_session_activity(session, generation, action_id, response)
            .await
    }

    /// Forward causal state without interpreting history, transport or persistence.
    async fn read_execution_payload(
        &self,
        params: agent_protocol::AgentExecutionPayloadParams,
    ) -> TalosResult<agent_protocol::AgentExecutionPayloadResult> {
        self.session_harness(&params.session)
            .await?
            .read_execution_payload(params)
            .await
    }
    async fn read_session_events(
        &self,
        _params: agent_protocol::AgentSessionEventsParams,
    ) -> TalosResult<agent_protocol::AgentSessionEventsResult> {
        Err(talos_error::TalosError::new(
            talos_error::ErrorCode::ServiceUnavailable,
            "Worker execution replay is unavailable.",
        ))
    }
    async fn read_session_execution_state(
        &self,
        _session: AgentSessionContext,
    ) -> TalosResult<Option<agent_protocol::SessionExecutionState>> {
        Ok(None)
    }

    /// Forward one fresh or continuation Turn admission to its bound Harness.
    async fn start(&self, params: AgentRunParams) -> TalosResult<AgentRunExecution>;

    /// Forward live User input admission to its bound Harness.
    async fn submit_input(&self, params: AgentInputParams) -> TalosResult<AgentAdmission>;

    /// Interrupt one exact live invocation.
    async fn interrupt(&self, params: AgentInterruptParams) -> TalosResult<AgentInterruptOutcome>;

    /// Run one explicit Provider-owned Session compaction.
    async fn compact_session(&self, context: AgentContext) -> TalosResult<AgentRunExecution>;

    /// Clear reconstructable Provider-owned Session state.
    async fn clear_session(
        &self,
        params: AgentSessionContext,
        expected_history_cursor: talos_types::SessionHistoryCursor,
    ) -> TalosResult<()>;

    /// Permanently retire a deleted Session at its execution owner.
    async fn retire_session(
        &self,
        session: AgentSessionContext,
        expected: talos_types::SessionHistoryCursor,
    ) -> TalosResult<()> {
        self.session_harness(&session)
            .await?
            .retire_session(session, expected)
            .await
    }

    /// Release Provider-owned live Session resources.
    async fn close_session(
        &self,
        params: AgentSessionContext,
        expected_history_cursor: talos_types::SessionHistoryCursor,
    ) -> TalosResult<()>;

    /// Release the Harness resources owned by this process. Independent nodes keep running.
    async fn shutdown(&self, timeout: Duration) -> TalosResult<()>;
}
