use agent_protocol::{
    AgentAdmission, AgentContext, AgentInputParams, AgentInterruptParams, AgentRunExecution,
    AgentRunParams, AgentSessionContext,
};
use async_trait::async_trait;
use talos_agent_api::AgentInterruptOutcome;
use talos_error::TalosResult;

use super::AgentSelectionParams;

/// Single Service-to-Agent orchestration port.
///
/// Implementations resolve one immutable Agent binding and forward the same
/// typed objects to its Harness. They must not construct product Context,
/// persist events, interpret concrete Provider configuration, or expose transport DTOs.
#[async_trait]
pub trait AgentCoordinator: Send + Sync {
    /// Resolve the Agent selected for new Session creation.
    async fn resolve_agent(&self, params: AgentSelectionParams) -> TalosResult<String>;

    /// Verify that the local execution runtime is available and eligible to start
    /// a new Session for `agent_id`, rejecting foreign targets.
    async fn ensure_new_session_eligible(
        &self,
        agent_id: &str,
        user_id: &str,
        target_node_id: Option<&str>,
    ) -> TalosResult<()>;

    /// Check that a node's environment is available without cloning the environment handle.
    async fn ensure_node_environment_available(
        &self,
        node_id: &str,
        user_id: &str,
    ) -> TalosResult<()> {
        self.node_environment(node_id, user_id).await.map(|_| ())
    }

    /// Resolve a node's environment after checking trusted actor ownership and availability.
    /// No Session is required. Omitted product targets are resolved by Service before calling.
    async fn node_environment(
        &self,
        node_id: &str,
        user_id: &str,
    ) -> TalosResult<std::sync::Arc<dyn agent_protocol::NodeEnvironment>> {
        let _ = (node_id, user_id);
        Err(talos_error::TalosError::new(
            talos_error::ErrorCode::ServiceUnavailable,
            "Computer node environment is unavailable",
        ))
    }

    /// Refresh routing hints and return the current observations from an already
    /// authorized Computer registration. The inventory owner holds the lifecycle
    /// guard. Initial publication can precede the Computer's first heartbeat.
    async fn refresh_node_inventory(
        &self,
        _node_id: &str,
        _context: agent_protocol::EnvironmentContext,
    ) -> TalosResult<Vec<agent_protocol::AgentDefinitionObservation>> {
        Err(talos_error::TalosError::new(
            talos_error::ErrorCode::ServiceUnavailable,
            "Computer node inventory is unavailable.",
        ))
    }

    /// Resolve the Session's pinned execution port for Workspace maintenance.
    /// The caller must use trusted Session context; node ownership and availability are checked here.
    async fn session_harness(
        &self,
        context: &AgentSessionContext,
    ) -> TalosResult<std::sync::Arc<dyn agent_protocol::AgentHarness>> {
        let _ = context;
        Err(talos_error::TalosError::internal(
            "Coordinator does not provide Session maintenance",
        ))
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
}
