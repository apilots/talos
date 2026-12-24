use std::collections::HashMap;
use std::sync::Arc;

use agent_protocol::{
    AgentAdmission, AgentContext, AgentDefinitionReadParams, AgentHarness, AgentInputParams,
    AgentInterruptParams, AgentRunExecution, AgentRunParams, AgentSessionContext,
};
use async_trait::async_trait;
use talos_agent::ProviderInstanceKey;
use talos_agent_api::AgentInterruptOutcome;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::node::NodeStore;
use talos_store::session::SessionStore;

use talos_types::{AgentProviderKind, NodeMode, NodeStatus, LOCAL_COMPUTER_ID};

use super::{
    AgentCoordinator, LocalAgentAvailability, LocalExecution, LocalExecutionBackend, LocalTarget,
};

struct LocalRuntime {
    backend: LocalExecutionBackend,
    environment: Option<Arc<dyn agent_protocol::NodeEnvironment>>,
    fallback_inventory: HashMap<String, LocalAgentAvailability>,
}

/// Minimal Coordinator forwarding Session bindings to the local execution runtime until A08 removes it.
pub struct Coordinator {
    local: Option<LocalRuntime>,
    session_store: Arc<dyn SessionStore>,
    node_store: Arc<dyn NodeStore>,
}

impl Coordinator {
    /// Create a Coordinator without local execution dependencies.
    /// Execution-dependent requests fail explicitly with [`ErrorCode::ServiceUnavailable`].
    pub fn new(session_store: Arc<dyn SessionStore>, node_store: Arc<dyn NodeStore>) -> Self {
        Self {
            local: None,
            session_store,
            node_store,
        }
    }

    /// Create a Coordinator wired to local execution dependencies supplied at assembly time.
    pub fn with_local_execution(
        session_store: Arc<dyn SessionStore>,
        node_store: Arc<dyn NodeStore>,
        local: LocalExecution,
    ) -> TalosResult<Self> {
        let mut fallback_inventory = HashMap::with_capacity(local.agent_inventory.len());
        for entry in local.agent_inventory {
            if entry.agent_id.trim().is_empty() {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "inventory agent ids cannot be empty",
                ));
            }
            fallback_inventory.insert(entry.agent_id.clone(), entry);
        }
        Ok(Self {
            local: Some(LocalRuntime {
                backend: local.backend,
                environment: local.environment,
                fallback_inventory,
            }),
            session_store,
            node_store,
        })
    }

    fn local_runtime(&self) -> TalosResult<&LocalRuntime> {
        self.local.as_ref().ok_or_else(execution_unavailable)
    }

    fn local_environment_ref(
        &self,
        node_id: &str,
    ) -> TalosResult<Arc<dyn agent_protocol::NodeEnvironment>> {
        if node_id != LOCAL_COMPUTER_ID {
            return Err(execution_unavailable());
        }
        self.local_runtime()?
            .environment
            .clone()
            .ok_or_else(execution_unavailable)
    }

    async fn validate_session_binding(
        &self,
        provider_kind: AgentProviderKind,
        bound_agent_id: Option<&str>,
        session_id: &str,
        user_id: Option<&str>,
    ) -> TalosResult<()> {
        if bound_agent_id.is_some_and(|agent_id| agent_id.trim().is_empty()) {
            return Err(TalosError::internal("Agent binding cannot be empty"));
        }
        let record = self
            .session_store
            .get_session_record(session_id)
            .await?
            .ok_or_else(|| {
                TalosError::new(ErrorCode::SessionNotFound, "Agent Session is not found")
            })?;
        let namespace = self
            .session_store
            .get_workspace_user_id(session_id)
            .await?
            .unwrap_or_else(|| record.user_id.clone());
        if record.provider_kind != provider_kind
            || record.bound_agent_id.as_deref() != bound_agent_id
            || user_id.is_some_and(|user_id| user_id != namespace)
        {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Agent Session binding does not match request",
            ));
        }
        Ok(())
    }

    async fn target(
        &self,
        provider_kind: AgentProviderKind,
        bound_agent_id: Option<&str>,
        session_id: &str,
        user_id: Option<&str>,
    ) -> TalosResult<LocalTarget> {
        self.validate_session_binding(provider_kind, bound_agent_id, session_id, user_id)
            .await?;
        let local = self.local_runtime()?;
        match &local.backend {
            LocalExecutionBackend::Engine(engine) => Ok(LocalTarget::Engine(engine.clone())),
            LocalExecutionBackend::Factory(factory) => {
                (factory)(provider_kind, bound_agent_id).map(LocalTarget::Harness)
            }
        }
    }

    async fn session_target(&self, session: &AgentSessionContext) -> TalosResult<LocalTarget> {
        self.target(
            session.provider_kind,
            session.bound_agent_id.as_deref(),
            &session.session_id,
            Some(&session.workspace.user_id),
        )
        .await
    }

    async fn harness(
        &self,
        provider_kind: AgentProviderKind,
        bound_agent_id: Option<&str>,
        session_id: &str,
        user_id: Option<&str>,
    ) -> TalosResult<Arc<dyn AgentHarness>> {
        self.validate_session_binding(provider_kind, bound_agent_id, session_id, user_id)
            .await?;
        let local = self.local_runtime()?;
        match &local.backend {
            LocalExecutionBackend::Engine(engine) => engine.engine.harness(
                &ProviderInstanceKey::for_session(provider_kind, bound_agent_id),
            ),
            LocalExecutionBackend::Factory(factory) => (factory)(provider_kind, bound_agent_id),
        }
    }

    async fn session_environment(
        &self,
        context: &AgentSessionContext,
    ) -> TalosResult<Arc<dyn agent_protocol::NodeEnvironment>> {
        self.validate_session_binding(
            context.provider_kind,
            context.bound_agent_id.as_deref(),
            &context.session_id,
            Some(&context.workspace.user_id),
        )
        .await?;
        self.local_environment_ref(LOCAL_COMPUTER_ID)
    }

    async fn validate_environment_node(&self, node_id: &str) -> TalosResult<()> {
        if node_id.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Node ID cannot be empty",
            ));
        }
        if node_id != LOCAL_COMPUTER_ID {
            return Err(TalosError::new(
                ErrorCode::ResourceNotFound,
                "Computer node was not found",
            ));
        }
        self.validate_local_computer().await
    }

    async fn validate_local_computer(&self) -> TalosResult<()> {
        let node = self
            .node_store
            .get(LOCAL_COMPUTER_ID)
            .await?
            .ok_or_else(|| {
                TalosError::new(ErrorCode::ResourceNotFound, "Computer node was not found")
            })?;
        if node.mode() != NodeMode::Local
            || node.owner_user_id.is_some()
            || node.status != NodeStatus::Enabled
        {
            return Err(node_unavailable());
        }
        Ok(())
    }
}

fn execution_unavailable() -> TalosError {
    TalosError::new(
        ErrorCode::ServiceUnavailable,
        "Execution runtime is unavailable",
    )
}

fn node_unavailable() -> TalosError {
    TalosError::new(
        ErrorCode::ServiceUnavailable,
        "Bound Agent execution node is unavailable",
    )
}

#[async_trait]
impl AgentCoordinator for Coordinator {
    async fn read_execution_payload(
        &self,
        params: agent_protocol::AgentExecutionPayloadParams,
    ) -> TalosResult<agent_protocol::AgentExecutionPayloadResult> {
        self.session_environment(&params.session)
            .await?
            .read_execution_payload(params)
            .await
    }
    async fn read_session_events(
        &self,
        params: agent_protocol::AgentSessionEventsParams,
    ) -> TalosResult<agent_protocol::AgentSessionEventsResult> {
        self.session_environment(&params.session)
            .await?
            .read_session_events(params)
            .await
    }
    async fn read_session_execution_state(
        &self,
        session: AgentSessionContext,
    ) -> TalosResult<Option<agent_protocol::SessionExecutionState>> {
        self.session_environment(&session)
            .await?
            .read_session_execution_state(session)
            .await
    }

    async fn local_environment(
        &self,
        node_id: &str,
        _user_id: &str,
    ) -> TalosResult<Arc<dyn agent_protocol::NodeEnvironment>> {
        self.validate_environment_node(node_id).await?;
        self.local_environment_ref(node_id)
    }

    async fn ensure_local_environment_available(
        &self,
        node_id: &str,
        _user_id: &str,
    ) -> TalosResult<()> {
        self.validate_environment_node(node_id).await?;
        self.local_environment_ref(node_id).map(|_| ())
    }

    async fn session_harness(
        &self,
        context: &AgentSessionContext,
    ) -> TalosResult<Arc<dyn AgentHarness>> {
        self.harness(
            context.provider_kind,
            context.bound_agent_id.as_deref(),
            &context.session_id,
            Some(&context.workspace.user_id),
        )
        .await
    }

    fn session_gate(&self) -> Option<crate::turn::session_gate::SessionGate> {
        match &self.local.as_ref()?.backend {
            LocalExecutionBackend::Engine(engine) => Some(engine.engine.session_gate()),
            LocalExecutionBackend::Factory(_) => None,
        }
    }

    async fn ensure_new_session_eligible(
        &self,
        provider_kind: AgentProviderKind,
        bound_agent_id: Option<&str>,
        _user_id: &str,
        target_node_id: Option<&str>,
    ) -> TalosResult<()> {
        if let Some(node_id) = target_node_id {
            self.validate_environment_node(node_id).await?;
        } else {
            self.validate_local_computer().await?;
        }
        let local = self.local_runtime()?;
        match bound_agent_id {
            None => match &local.backend {
                LocalExecutionBackend::Engine(engine) => engine
                    .engine
                    .harness(&ProviderInstanceKey::Shared(provider_kind))
                    .map(|_| ()),
                LocalExecutionBackend::Factory(factory) => {
                    (factory)(provider_kind, None).map(|_| ())
                }
            },
            Some(agent_id) => {
                if agent_id.trim().is_empty() {
                    return Err(TalosError::new(
                        ErrorCode::InvalidRequest,
                        "Agent ID cannot be empty",
                    ));
                }
                if let Some(environment) = &local.environment {
                    match environment
                        .read_agent_definition(
                            crate::access::environment_context(&crate::Actor::auth_disabled()),
                            AgentDefinitionReadParams {
                                agent_id: agent_id.to_owned(),
                            },
                        )
                        .await
                    {
                        Ok(info) => {
                            if info.provider_kind != provider_kind {
                                return Err(TalosError::new(
                                    ErrorCode::PermissionDenied,
                                    "Agent Session binding does not match request",
                                ));
                            }
                            if !info.enabled {
                                return Err(TalosError::new(
                                    ErrorCode::Conflict,
                                    "This Agent is disabled for new conversations.",
                                ));
                            }
                            if !info.provider_available {
                                return Err(TalosError::new(
                                    ErrorCode::ProviderUnavailable,
                                    "Agent Provider is unavailable on this Computer.",
                                ));
                            }
                            return Ok(());
                        }
                        Err(err) if err.is_code(ErrorCode::ServiceUnavailable) => {}
                        Err(err) => return Err(err),
                    }
                }
                let entry = local.fallback_inventory.get(agent_id).ok_or_else(|| {
                    TalosError::new(
                        ErrorCode::ResourceNotFound,
                        format!("Agent '{agent_id}' is not available for new conversations"),
                    )
                })?;
                if !entry.enabled {
                    return Err(TalosError::new(
                        ErrorCode::Conflict,
                        "This Agent is disabled for new conversations.",
                    ));
                }
                if !entry.provider_available {
                    return Err(TalosError::new(
                        ErrorCode::ProviderUnavailable,
                        "Agent Provider is unavailable on this Computer.",
                    ));
                }
                Ok(())
            }
        }
    }

    async fn start(&self, params: AgentRunParams) -> TalosResult<AgentRunExecution> {
        match self.session_target(&params.context.session).await? {
            LocalTarget::Engine(local) => {
                local
                    .engine
                    .start_turn(params, &local.coordinator_id, &local.bind)
                    .await
            }
            LocalTarget::Harness(harness) => harness.start(params).await,
        }
    }

    async fn submit_input(&self, params: AgentInputParams) -> TalosResult<AgentAdmission> {
        match self
            .target(
                params.provider_kind,
                params.bound_agent_id.as_deref(),
                &params.identity.session_id,
                None,
            )
            .await?
        {
            LocalTarget::Engine(local) => {
                local
                    .engine
                    .submit_turn_input(params, &local.coordinator_id)
                    .await
            }
            LocalTarget::Harness(harness) => harness.submit_input(params).await,
        }
    }

    async fn interrupt(&self, params: AgentInterruptParams) -> TalosResult<AgentInterruptOutcome> {
        match self
            .target(
                params.provider_kind,
                params.bound_agent_id.as_deref(),
                &params.identity.session_id,
                None,
            )
            .await?
        {
            LocalTarget::Engine(local) => {
                local
                    .engine
                    .interrupt_turn(params, &local.coordinator_id)
                    .await
            }
            LocalTarget::Harness(harness) => harness.interrupt(params).await,
        }
    }

    async fn compact_session(&self, context: AgentContext) -> TalosResult<AgentRunExecution> {
        match self.session_target(&context.session).await? {
            LocalTarget::Engine(local) => {
                local
                    .engine
                    .compact_session_turn(context, &local.coordinator_id, &local.bind)
                    .await
            }
            LocalTarget::Harness(harness) => harness.compact_session(context).await,
        }
    }

    async fn clear_session(
        &self,
        params: AgentSessionContext,
        expected_history_cursor: talos_types::SessionHistoryCursor,
    ) -> TalosResult<()> {
        match self.session_target(&params).await? {
            LocalTarget::Engine(local) => {
                local
                    .engine
                    .clear_session_history(params, expected_history_cursor, &local.coordinator_id)
                    .await
            }
            LocalTarget::Harness(harness) => {
                harness.clear_session(params, expected_history_cursor).await
            }
        }
    }

    async fn retire_session(
        &self,
        params: AgentSessionContext,
        expected_history_cursor: talos_types::SessionHistoryCursor,
    ) -> TalosResult<()> {
        match self.session_target(&params).await? {
            LocalTarget::Engine(local) => {
                local
                    .engine
                    .retire_session_history(params, expected_history_cursor, &local.coordinator_id)
                    .await
            }
            LocalTarget::Harness(harness) => {
                harness
                    .retire_session(params, expected_history_cursor)
                    .await
            }
        }
    }

    async fn close_session(
        &self,
        params: AgentSessionContext,
        expected_history_cursor: talos_types::SessionHistoryCursor,
    ) -> TalosResult<()> {
        match self.session_target(&params).await? {
            LocalTarget::Engine(local) => {
                local
                    .engine
                    .close_session_resources(params, expected_history_cursor, &local.coordinator_id)
                    .await
            }
            LocalTarget::Harness(harness) => {
                harness.close_session(params, expected_history_cursor).await
            }
        }
    }

    async fn fork_session_history(
        &self,
        params: agent_protocol::AgentSessionForkParams,
    ) -> TalosResult<i64> {
        if params.source.bound_agent_id.is_some() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Fork is available for ordinary Provider Sessions only.",
            ));
        }
        if params.target.provider_kind != params.source.provider_kind
            || params.target.bound_agent_id != params.source.bound_agent_id
            || params.target.workspace.user_id != params.source.workspace.user_id
        {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Agent Session fork binding does not match request",
            ));
        }
        // Check target first so idempotent replays still resolve after source deletion,
        // falling back to source only when target has not been persisted yet.
        let target = match self.session_target(&params.target).await {
            Ok(target) => target,
            Err(error) if error.is_code(ErrorCode::SessionNotFound) => {
                self.session_target(&params.source).await?
            }
            Err(error) => return Err(error),
        };
        match target {
            LocalTarget::Engine(local) => {
                local
                    .engine
                    .fork_session_history_typed(params, &local.coordinator_id)
                    .await
            }
            LocalTarget::Harness(harness) => harness.fork_session_history(params).await,
        }
    }

    async fn session_subagents(
        &self,
        root: AgentSessionContext,
        page: talos_types::SessionSubagentsRequest,
    ) -> TalosResult<agent_protocol::ChildPage> {
        match self.session_target(&root).await? {
            LocalTarget::Engine(local) => local.engine.session_subagents_typed(root, page).await,
            LocalTarget::Harness(harness) => harness.session_subagents(root, page).await,
        }
    }

    async fn automation(
        &self,
        context: AgentContext,
        command: agent_protocol::AutomationCommand,
    ) -> TalosResult<agent_protocol::AutomationReply> {
        match self.session_target(&context.session).await? {
            LocalTarget::Engine(local) => {
                local
                    .engine
                    .automation_typed(context, &local.coordinator_id, &local.bind, command)
                    .await
            }
            LocalTarget::Harness(harness) => harness.automation(context, command).await,
        }
    }

    async fn session_send(
        &self,
        context: AgentContext,
        owner: String,
        request: talos_types::SessionSendRequest,
    ) -> TalosResult<talos_types::SessionSendResponse> {
        match self.session_target(&context.session).await? {
            LocalTarget::Engine(local) => {
                local
                    .engine
                    .session_send_typed(context, &local.coordinator_id, &local.bind, owner, request)
                    .await
            }
            LocalTarget::Harness(harness) => harness.session_send(context, owner, request).await,
        }
    }

    async fn message_queue(
        &self,
        context: AgentContext,
        command: agent_protocol::QueueCommand,
    ) -> TalosResult<agent_protocol::QueueReply> {
        match self.session_target(&context.session).await? {
            LocalTarget::Engine(local) => {
                local
                    .engine
                    .message_queue_typed(context, &local.coordinator_id, &local.bind, command)
                    .await
            }
            LocalTarget::Harness(harness) => harness.message_queue(context, command).await,
        }
    }

    async fn generate_session_title(
        &self,
        params: agent_protocol::AgentSessionTitleParams,
    ) -> TalosResult<Option<agent_protocol::AgentSessionTitleResult>> {
        match self.session_target(&params.session).await? {
            LocalTarget::Engine(local) => local.engine.generate_session_title_typed(params).await,
            LocalTarget::Harness(harness) => harness.generate_session_title(params).await,
        }
    }

    async fn form_dream_memory(
        &self,
        params: agent_protocol::DreamMemoryParams,
    ) -> TalosResult<agent_protocol::DreamMemoryResult> {
        match self.session_target(&params.session).await? {
            LocalTarget::Engine(local) => {
                local
                    .engine
                    .form_dream_memory_typed(params, &local.coordinator_id, &local.bind)
                    .await
            }
            LocalTarget::Harness(harness) => harness.form_dream_memory(params).await,
        }
    }
}

#[cfg(test)]
#[path = "coordinator_tests.rs"]
mod tests;
