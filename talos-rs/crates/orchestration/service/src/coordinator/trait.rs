use agent_protocol::{
    AgentAdmission, AgentContext, AgentInputParams, AgentInterruptParams, AgentRunExecution,
    AgentRunParams, AgentSessionContext,
};
use async_trait::async_trait;
use talos_agent_api::AgentInterruptOutcome;
use talos_error::TalosResult;
use talos_types::AgentProviderKind;

/// Single Service-to-Agent orchestration port.
///
/// Implementations resolve one immutable Agent binding and forward the same
/// typed objects to its Harness. They must not construct product Context,
/// persist events, interpret concrete Provider configuration, or expose transport DTOs.
#[async_trait]
pub trait AgentCoordinator: Send + Sync {
    /// Expose the local SessionGate when backed by an in-process ExecutionEngine.
    #[doc(hidden)]
    fn session_gate(&self) -> Option<crate::turn::session_gate::SessionGate> {
        None
    }

    /// Verify that the local execution runtime is available and eligible to start
    /// a new Session for `(provider_kind, bound_agent_id)`, rejecting foreign or disabled Agents.
    async fn ensure_new_session_eligible(
        &self,
        provider_kind: AgentProviderKind,
        bound_agent_id: Option<&str>,
        user_id: &str,
        target_node_id: Option<&str>,
    ) -> TalosResult<()>;

    /// Check that the local execution environment is available without cloning its handle.
    async fn ensure_local_environment_available(
        &self,
        node_id: &str,
        user_id: &str,
    ) -> TalosResult<()> {
        self.local_environment(node_id, user_id).await.map(|_| ())
    }

    /// Resolve the local execution environment after checking trusted actor ownership
    /// and availability. Rejects non-local Computer targets.
    async fn local_environment(
        &self,
        node_id: &str,
        user_id: &str,
    ) -> TalosResult<std::sync::Arc<dyn agent_protocol::NodeEnvironment>> {
        let _ = (node_id, user_id);
        Err(talos_error::TalosError::new(
            talos_error::ErrorCode::ServiceUnavailable,
            "Local execution environment is unavailable",
        ))
    }

    /// Refresh routing hints and return the current observations from the local
    /// execution runtime. The inventory owner holds the lifecycle guard.
    async fn refresh_agent_inventory(
        &self,
        _context: agent_protocol::EnvironmentContext,
    ) -> TalosResult<Vec<agent_protocol::AgentDefinitionObservation>> {
        Err(talos_error::TalosError::new(
            talos_error::ErrorCode::ServiceUnavailable,
            "Local Agent inventory is unavailable.",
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
            "Execution replay is unavailable.",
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

    /// Fork Session execution history onto a child Session.
    async fn fork_session_history(
        &self,
        params: agent_protocol::AgentSessionForkParams,
    ) -> TalosResult<i64> {
        if params.target.provider_kind != params.source.provider_kind
            || params.target.bound_agent_id != params.source.bound_agent_id
            || params.target.workspace.user_id != params.source.workspace.user_id
        {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::PermissionDenied,
                "Agent Session fork binding does not match request",
            ));
        }
        let harness = match self.session_harness(&params.target).await {
            Ok(harness) => harness,
            Err(error) if error.is_code(talos_error::ErrorCode::SessionNotFound) => {
                self.session_harness(&params.source).await?
            }
            Err(error) => return Err(error),
        };
        harness.fork_session_history(params).await
    }

    /// List subagent child Sessions under a root Session.
    async fn session_subagents(
        &self,
        root: AgentSessionContext,
        page: talos_types::SessionSubagentsRequest,
    ) -> TalosResult<agent_protocol::ChildPage> {
        self.session_harness(&root)
            .await?
            .session_subagents(root, page)
            .await
    }

    /// Execute an automation command against the bound Session owner.
    async fn automation(
        &self,
        context: AgentContext,
        command: agent_protocol::AutomationCommand,
    ) -> TalosResult<agent_protocol::AutomationReply> {
        self.session_harness(&context.session)
            .await?
            .automation(context, command)
            .await
    }

    /// Deliver a personal-Agent `session_send` message into the target Session.
    async fn session_send(
        &self,
        context: AgentContext,
        owner: String,
        request: talos_types::SessionSendRequest,
    ) -> TalosResult<talos_types::SessionSendResponse> {
        self.session_harness(&context.session)
            .await?
            .session_send(context, owner, request)
            .await
    }

    /// Execute or watch a Session message-queue command.
    async fn message_queue(
        &self,
        context: AgentContext,
        command: agent_protocol::QueueCommand,
    ) -> TalosResult<agent_protocol::QueueReply> {
        self.session_harness(&context.session)
            .await?
            .message_queue(context, command)
            .await
    }

    /// Generate or read a retained Session title.
    async fn generate_session_title(
        &self,
        params: agent_protocol::AgentSessionTitleParams,
    ) -> TalosResult<Option<agent_protocol::AgentSessionTitleResult>> {
        self.session_harness(&params.session)
            .await?
            .generate_session_title(params)
            .await
    }

    /// Run or acknowledge Dream Memory formation for a Session.
    async fn form_dream_memory(
        &self,
        params: agent_protocol::DreamMemoryParams,
    ) -> TalosResult<agent_protocol::DreamMemoryResult> {
        self.session_harness(&params.session)
            .await?
            .form_dream_memory(params)
            .await
    }
}
