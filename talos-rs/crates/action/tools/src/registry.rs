use crate::handlers::{DynamicToolHandler, LocalToolHandler, ToolHandler};
use crate::invocation::{ToolDispatchContext, ToolInvocation};
use crate::mcp::McpConnectionManager;
use crate::orchestrator::{RegistryOrchestrator, ToolPreparation};
use crate::output::{
    TalosToolErrorKind, ToolDispatchFailure, ToolDispatchOutcome, ToolDispatchResult,
    ToolOutputPayload,
};
use crate::r#trait::Tool;
use crate::router::ToolRouter;
use crate::spec::{
    default_governance_for_source, RegisteredToolSpec, ToolCatalog, ToolSelection,
    ToolSelectionRequest, ToolSource, ToolVisibility,
};
use crate::state::get_session_tool_state;
use crate::ToolContext;
use crate::{AgentControl, AutomationControl, ToolEnvironment};
use async_trait::async_trait;
use dashmap::DashMap;
use serde_json::Value;
use std::collections::BTreeSet;
use std::sync::{Arc, RwLock};
use talos_config::AgentKernelConfig;
use talos_error::{TalosError, TalosResult};
use talos_llm_provider::ToolDefinition;
use talos_memory::{MemoryReader, UserWorkspaceMemoryWriter};
use talos_tools_policy::{ToolPolicy, ToolPolicyChecker};
use talos_tools_sandbox::{
    ToolGovernanceArgumentOverride, ToolGovernanceSpec, ToolSandbox, ToolSandboxMode,
};
use tracing::warn;

const GATE_SOURCE_ALLOW_LIST: &str = "allow_list";
const GATE_SOURCE_TOOL_SEMANTIC: &str = "tool_semantic";

mod catalog;
mod grep_recovery;
mod output_limits;

use talos_types::tool_prompt::{ToolPromptCatalog, ToolPromptEntry, ToolPromptProvider};

pub trait ToolDefinitionProvider: ToolPromptProvider {
    fn get_tool_definitions(&self) -> Vec<ToolDefinition>;

    fn get_tool_selection(&self, _request: &ToolSelectionRequest) -> ToolSelection {
        let definitions = self.get_tool_definitions();
        ToolSelection::new(
            definitions
                .into_iter()
                .map(|definition| {
                    RegisteredToolSpec::local_function(
                        definition,
                        crate::spec::ToolParallelism::SerialOnly,
                        false,
                    )
                })
                .collect(),
            Vec::new(),
            Vec::new(),
        )
    }

    fn get_tool_definitions_for_request(
        &self,
        request: &ToolSelectionRequest,
    ) -> Vec<ToolDefinition> {
        self.get_tool_selection(request).model_definitions()
    }
}

#[async_trait]
pub trait ToolExecutorPort: ToolDefinitionProvider + Send + Sync {
    fn build_function_invocation(
        &self,
        call_id: String,
        tool_name: String,
        arguments: Value,
    ) -> TalosResult<ToolInvocation>;

    async fn execute_invocation_with_context(
        &self,
        invocation: ToolInvocation,
        context: ToolContext,
    ) -> ToolDispatchResult<ToolDispatchOutcome>;

    fn tool_supports_parallel(&self, name: &str, workspace_roots: &[&std::path::Path]) -> bool;

    fn tool_is_mutating(&self, name: &str) -> bool;

    /// Supplies the application-owned file capability for tool image consumption.
    fn image_store(&self) -> Option<Arc<dyn crate::ToolImageStore>> {
        None
    }

    fn build_context(
        &self,
        session_id: String,
        user_id: String,
        kernel_config: Option<Arc<AgentKernelConfig>>,
    ) -> ToolContext;
}

pub trait ToolRuntime: ToolDefinitionProvider + ToolExecutorPort + Send + Sync {}

struct CapabilitySlot<T>(RwLock<Option<T>>);

impl<T> Default for CapabilitySlot<T> {
    fn default() -> Self {
        Self(RwLock::new(None))
    }
}

impl<T: Clone> CapabilitySlot<T> {
    fn set(&self, value: T) {
        *self.0.write().expect("capability slot lock poisoned") = Some(value);
    }

    fn get(&self) -> Option<T> {
        self.0
            .read()
            .expect("capability slot lock poisoned")
            .clone()
    }
}

/// Registry for managing tools with security policies.
pub struct ToolRegistry {
    subagent_models: Option<Arc<dyn Fn() -> Vec<talos_types::ModelInfo> + Send + Sync>>,
    specs: DashMap<String, RegisteredToolSpec>,
    handlers: DashMap<String, Arc<dyn ToolHandler>>,
    router: ToolRouter,
    policy_checker: ToolPolicyChecker,
    agent_control: CapabilitySlot<Arc<dyn AgentControl>>,
    session_control: CapabilitySlot<Arc<dyn crate::SessionControl>>,
    worktree_control: CapabilitySlot<Arc<dyn crate::WorktreeControl>>,
    automation_control: CapabilitySlot<Arc<dyn AutomationControl>>,
    mcp_manager: CapabilitySlot<Arc<McpConnectionManager>>,
    image_store: CapabilitySlot<Arc<dyn crate::ToolImageStore>>,
    memory_reader: CapabilitySlot<Arc<dyn MemoryReader>>,
    user_workspace_memory_writer: CapabilitySlot<Arc<dyn UserWorkspaceMemoryWriter>>,
    sandbox: ToolSandbox,
    tool_environment: Arc<ToolEnvironment>,
}

impl ToolRegistry {
    fn policy_failure(error: TalosError) -> ToolDispatchFailure {
        if error.is_code(talos_error::ErrorCode::PermissionDenied) {
            ToolDispatchFailure::classified(
                TalosError::new(
                    talos_error::ErrorCode::PermissionDenied,
                    "authorization denied",
                )
                .with_source(error),
                TalosToolErrorKind::PermissionRejection,
                Some(GATE_SOURCE_ALLOW_LIST),
            )
        } else {
            error.into()
        }
    }

    fn pre_execute_failure(error: TalosError) -> ToolDispatchFailure {
        match error.error_code() {
            talos_error::ErrorCode::InvalidRequest => ToolDispatchFailure::classified(
                error,
                TalosToolErrorKind::ValidationFailure,
                Some(GATE_SOURCE_TOOL_SEMANTIC),
            ),
            talos_error::ErrorCode::PermissionDenied => ToolDispatchFailure::classified(
                TalosError::new(
                    talos_error::ErrorCode::PermissionDenied,
                    "authorization denied",
                )
                .with_source(error),
                TalosToolErrorKind::PermissionRejection,
                Some(GATE_SOURCE_TOOL_SEMANTIC),
            ),
            _ => error.into(),
        }
    }

    fn sandbox_failure(error: TalosError) -> ToolDispatchFailure {
        if error.is_code(talos_error::ErrorCode::PermissionDenied) {
            ToolDispatchFailure::classified(
                error,
                TalosToolErrorKind::PermissionRejection,
                Some("sandbox_policy"),
            )
        } else {
            error.into()
        }
    }

    fn execution_failure(error: TalosError) -> ToolDispatchFailure {
        match error.error_code() {
            talos_error::ErrorCode::InvalidRequest => ToolDispatchFailure::classified(
                error,
                TalosToolErrorKind::ValidationFailure,
                Some(GATE_SOURCE_TOOL_SEMANTIC),
            ),
            talos_error::ErrorCode::PermissionDenied => Self::sandbox_failure(error),
            talos_error::ErrorCode::ToolExecutionFailed => {
                ToolDispatchFailure::classified(error, TalosToolErrorKind::RuntimeFailure, None)
            }
            _ => error.into(),
        }
    }

    fn is_static_policy_exempt(spec: &RegisteredToolSpec) -> bool {
        matches!(spec.source, ToolSource::Mcp)
    }

    fn requires_tool_search_activation(spec: &RegisteredToolSpec) -> bool {
        matches!(spec.source, ToolSource::Mcp | ToolSource::Dynamic)
    }

    fn normalize_registered_spec(mut spec: RegisteredToolSpec) -> RegisteredToolSpec {
        if Self::requires_tool_search_activation(&spec)
            && !matches!(spec.visibility, ToolVisibility::Disabled)
        {
            spec.visibility = ToolVisibility::Deferred;
        }
        spec
    }

    fn register_local_tool(&self, tool: Arc<dyn Tool>) {
        let tool_name = tool.internal_name().to_string();
        let mutating = tool.mutating();
        let source = tool.source();
        let sandbox_operation = tool.sandbox_operation();
        let spec = RegisteredToolSpec::new(
            ToolDefinition::new(tool.name(), tool.description(), tool.parameters_schema()),
            source,
            tool.payload_kind(),
            tool.parallelism(),
            mutating,
            Self::default_governance(tool.internal_name(), source, sandbox_operation),
        )
        .with_optional_sandbox_operation(sandbox_operation)
        .with_internal_name(tool.internal_name())
        .with_aliases(tool.aliases().iter().copied())
        .with_visibility(tool.visibility())
        .with_behavior_flags(tool.behavior_flags())
        .with_result_policy(tool.result_policy())
        .with_user_facing_name(tool.user_facing_name());
        self.register_handler(
            tool_name,
            spec,
            Arc::new(LocalToolHandler::new(tool, mutating)),
        );
    }

    fn default_governance(
        name: &str,
        source: ToolSource,
        sandbox_operation: Option<talos_tools_sandbox::ToolSandboxOperationKind>,
    ) -> ToolGovernanceSpec {
        match name {
            "bash" => ToolGovernanceSpec {
                preferred_sandbox: ToolSandboxMode::UseDefault,
                argument_override: ToolGovernanceArgumentOverride::BashCommandPermissions,
                escalation: talos_tools_sandbox::ToolEscalationPolicy::RequiresApproval,
            },
            _ if sandbox_operation.is_some() => ToolGovernanceSpec {
                preferred_sandbox: ToolSandboxMode::UseDefault,
                argument_override: ToolGovernanceArgumentOverride::None,
                escalation: talos_tools_sandbox::ToolEscalationPolicy::RequiresApproval,
            },
            _ => default_governance_for_source(source),
        }
    }

    fn activated_deferred_names(request: &ToolSelectionRequest) -> BTreeSet<String> {
        request
            .session_id
            .as_deref()
            .map(get_session_tool_state)
            .map(|state| state.deferred_tools.list().into_iter().collect())
            .unwrap_or_default()
    }

    fn input_contains_any(request: &ToolSelectionRequest, patterns: &[&str]) -> bool {
        let Some(user_input) = request.user_input.as_ref() else {
            return false;
        };
        let normalized = user_input.to_ascii_lowercase();
        patterns.iter().any(|pattern| normalized.contains(pattern))
    }

    fn should_activate_default_visible_tool(
        spec: &RegisteredToolSpec,
        request: &ToolSelectionRequest,
    ) -> bool {
        let name = spec.definition.name.as_str();
        if matches!(spec.visibility, ToolVisibility::AlwaysLoad) {
            return true;
        }
        if matches!(spec.source, ToolSource::Collaboration) {
            return true;
        }

        match name {
            "Bash" | "Read" | "Grep" | "Glob" | "Edit" | "Write" => true,
            "ToolSearch" => false,
            "WebFetch" | "WebSearch" => Self::input_contains_any(
                request,
                &[
                    "http", "www.", "url", "website", "web ", "search ", "latest", "news",
                ],
            ),
            "MemorySearch" | "MemoryGet" => Self::input_contains_any(
                request,
                &[
                    "memory",
                    "remember",
                    "recall",
                    "history",
                    "preference",
                    "decision",
                    "todo",
                ],
            ),
            "TodoWrite" => Self::input_contains_any(
                request,
                &["todo", "plan", "checklist", "step", "tasks", "task list"],
            ),
            "AskUserQuestion" => {
                Self::input_contains_any(request, &["clarify", "question", "ask", "need info"])
            }
            "AskUserForm" => Self::input_contains_any(
                request,
                &[
                    "form",
                    "clarify",
                    "question",
                    "ask",
                    "need info",
                    "input",
                    "fill",
                ],
            ),
            _ => matches!(spec.visibility, ToolVisibility::DefaultVisible),
        }
    }

    pub fn select_tools(&self, request: &ToolSelectionRequest) -> ToolSelection {
        self.select_with_activations(request, &Self::activated_deferred_names(request))
    }

    fn select_with_activations(
        &self,
        request: &ToolSelectionRequest,
        activated_deferred: &BTreeSet<String>,
    ) -> ToolSelection {
        let specs = self.build_catalog(true).specs().to_vec();
        let mut active = Vec::new();
        let mut deferred = Vec::new();
        let mut always_loaded = Vec::new();
        let mut tool_search_spec = None;

        for spec in specs {
            if matches!(spec.visibility, ToolVisibility::Disabled) {
                continue;
            }
            if spec.definition.name == "ToolSearch" {
                tool_search_spec = Some(spec);
                continue;
            }
            match spec.visibility {
                ToolVisibility::AlwaysLoad => always_loaded.push(spec),
                ToolVisibility::Deferred => {
                    if activated_deferred.contains(&spec.definition.name) {
                        active.push(spec);
                    } else {
                        deferred.push(spec);
                    }
                }
                ToolVisibility::DefaultVisible => {
                    if activated_deferred.contains(&spec.definition.name)
                        || Self::should_activate_default_visible_tool(&spec, request)
                    {
                        active.push(spec);
                    } else {
                        deferred.push(spec);
                    }
                }
                ToolVisibility::Disabled => {}
            }
        }

        if let Some(tool_search) = tool_search_spec {
            if !deferred.is_empty() {
                active.push(tool_search);
            }
        }

        ToolSelection::new(active, deferred, always_loaded)
    }

    /// Create a new registry with default policy.
    pub fn new() -> Self {
        Self::new_with_policy(ToolPolicy::default())
    }

    /// Create a new registry with a custom policy.
    pub fn new_with_policy(policy: ToolPolicy) -> Self {
        Self::new_with_policy_and_sandbox(policy, ToolSandbox::new())
    }

    /// Creates a registry with the default tool policy and an assembled sandbox facade.
    pub fn new_with_sandbox(sandbox: ToolSandbox) -> Self {
        Self::new_with_policy_and_sandbox(ToolPolicy::default(), sandbox)
    }

    /// Creates a registry with a runtime-selected sandbox that issues invocation-bound permits.
    pub fn new_with_policy_and_sandbox(policy: ToolPolicy, sandbox: ToolSandbox) -> Self {
        Self {
            specs: DashMap::new(),
            subagent_models: None,
            handlers: DashMap::new(),
            router: ToolRouter,
            policy_checker: ToolPolicyChecker::new(policy),
            agent_control: CapabilitySlot::default(),
            automation_control: CapabilitySlot::default(),
            session_control: CapabilitySlot::default(),
            worktree_control: CapabilitySlot::default(),
            memory_reader: CapabilitySlot::default(),
            mcp_manager: CapabilitySlot::default(),
            image_store: CapabilitySlot::default(),
            user_workspace_memory_writer: CapabilitySlot::default(),
            sandbox,
            tool_environment: Arc::new(ToolEnvironment::inherited()),
        }
    }

    /// Read the current catalog when constructing model-facing tools.
    pub fn with_subagent_models(
        mut self,
        models: impl Fn() -> Vec<talos_types::ModelInfo> + Send + Sync + 'static,
    ) -> Self {
        self.subagent_models = Some(Arc::new(models));
        self
    }

    /// Installs the execution runtime's environment before the registry is shared.
    /// This supplies subprocess PATH, not sandbox permissions or client settings.
    pub fn with_tool_environment(mut self, environment: ToolEnvironment) -> Self {
        self.tool_environment = Arc::new(environment);
        self
    }

    /// Register a legacy local tool by wrapping it into the new handler path.
    pub fn register(&self, tool: Arc<dyn Tool>) {
        self.register_local_tool(tool);
    }

    pub fn register_handler(
        &self,
        tool_name: impl Into<String>,
        spec: RegisteredToolSpec,
        handler: Arc<dyn ToolHandler>,
    ) {
        let tool_name = tool_name.into();
        let spec = Self::normalize_registered_spec(spec);
        if self.specs.insert(tool_name.clone(), spec).is_some() {
            warn!(tool_name = %tool_name, "overwriting tool spec");
        }
        if self.handlers.insert(tool_name.clone(), handler).is_some() {
            warn!(tool_name = %tool_name, "overwriting tool handler");
        }
    }

    /// Register a dynamic tool backed by an async callback.
    pub fn register_dynamic_tool(
        &self,
        spec: RegisteredToolSpec,
        func: crate::handlers::dynamic::DynamicToolFn,
    ) {
        let tool_name = spec.internal_name.clone();
        let handler = Arc::new(DynamicToolHandler::new(spec.source, func));
        self.register_handler(tool_name, spec, handler);
    }

    pub fn register_external_dynamic_tool(&self, mut spec: RegisteredToolSpec) {
        // The external handler can return Pending even for read-only calls.
        spec.behavior_flags.requires_user_interaction = true;
        let tool_name = spec.internal_name.clone();
        let handler = Arc::new(DynamicToolHandler::external(spec.source));
        self.register_handler(tool_name, spec, handler);
    }

    pub fn build_function_invocation(
        &self,
        call_id: impl Into<String>,
        tool_name: impl Into<String>,
        arguments: Value,
    ) -> TalosResult<ToolInvocation> {
        self.router
            .build_function_invocation(call_id, tool_name, arguments, &self.tool_catalog())
    }

    pub async fn execute_invocation_with_context(
        &self,
        invocation: ToolInvocation,
        context: ToolContext,
    ) -> ToolDispatchResult<ToolDispatchOutcome> {
        if let Some(spec) = self.tool_catalog().find(invocation.tool_name.as_str()) {
            if !Self::is_static_policy_exempt(spec) {
                if let Err(error) = self
                    .policy_checker
                    .check_tool_access(spec.definition.name.as_str())
                {
                    return Err(Self::policy_failure(error));
                }
            }
        } else {
            if let Err(error) = self
                .policy_checker
                .check_tool_access(invocation.tool_name.as_str())
            {
                return Err(Self::policy_failure(error));
            }
        }
        self.execute_invocation_unchecked_with_context(invocation, context)
            .await
    }

    pub async fn execute_invocation_unchecked_with_context(
        &self,
        invocation: ToolInvocation,
        context: ToolContext,
    ) -> ToolDispatchResult<ToolDispatchOutcome> {
        let max_output_bytes = output_limits::resolve_max_output_bytes(&context);
        let tool_name = invocation.tool_name.clone();
        let result = self
            .dispatch(invocation, ToolDispatchContext::new(context))
            .await?;
        Ok(output_limits::enforce_output_limits(
            tool_name.as_str(),
            result,
            max_output_bytes,
        ))
    }

    pub async fn dispatch(
        &self,
        invocation: ToolInvocation,
        mut context: ToolDispatchContext,
    ) -> ToolDispatchResult<ToolDispatchOutcome> {
        let resolved_mcp = self
            .mcp_manager
            .get()
            .and_then(|manager| manager.resolve(&invocation.tool_name));
        let (spec, handler) = if let Some((spec, handler)) = resolved_mcp {
            (spec, handler)
        } else {
            let catalog = self.tool_catalog();
            let spec = catalog
                .find(&invocation.tool_name)
                .cloned()
                .ok_or_else(|| {
                    TalosError::new(
                        talos_error::ErrorCode::ToolExecutionFailed,
                        "The requested tool is not available.",
                    )
                })?;
            let handler = self
                .handlers
                .get(&spec.internal_name)
                .map(|entry| entry.value().clone())
                .ok_or_else(|| {
                    TalosError::new(
                        talos_error::ErrorCode::ToolExecutionFailed,
                        "The requested tool is not available.",
                    )
                })?;
            (spec, handler)
        };
        let invocation = self
            .router
            .normalize(invocation, &ToolCatalog::new(vec![spec.clone()]))?;
        // A validated external receipt is the outcome of an already executed
        // call. Never invoke a newly registered handler to obtain it again.
        if let Some(talos_types::UserActionResponse::DynamicToolResult(result)) = context
            .tool_context()
            .get_user_action_response(&invocation.call_id)
        {
            if spec.source != ToolSource::Dynamic || !spec.behavior_flags.requires_user_interaction
            {
                return Err(TalosError::new(
                    talos_error::ErrorCode::PermissionDenied,
                    "The external tool changed while waiting for its result.",
                )
                .into());
            }
            return Ok(ToolDispatchOutcome::executed(if result.success {
                ToolOutputPayload::success_text(result.output)
            } else {
                ToolOutputPayload::failure_structured(result.output, None)
            }));
        }
        let tool_context = context.tool_context_mut();
        tool_context.bind_current_call_id(invocation.call_id.clone());
        tool_context.bind_tool_environment(Arc::clone(&self.tool_environment));
        let spec = Some(spec);
        if !handler.matches(&invocation) {
            return Err(TalosError::new(
                talos_error::ErrorCode::ToolExecutionFailed,
                format!(
                    "Tool '{}' invoked with incompatible payload",
                    invocation.tool_name
                ),
            )
            .into());
        }
        if let Err(error) = handler.pre_execute(&invocation, &context).await {
            return Err(Self::pre_execute_failure(error));
        }
        let file_system_access = match handler.requested_file_system_access(&invocation, &context) {
            Ok(access) => access,
            Err(error) => return Err(Self::pre_execute_failure(error)),
        };
        let ripgrep =
            self.prepare_ripgrep_recovery(&invocation, context.tool_context(), spec.as_ref());
        let orchestrator = RegistryOrchestrator::from_context(context.tool_context());
        let preparation = match orchestrator
            .prepare_execution(
                &invocation,
                &mut context,
                spec.as_ref(),
                file_system_access,
                &self.sandbox,
            )
            .await
        {
            Ok(preparation) => preparation,
            Err(error) => return Err(Self::sandbox_failure(error)),
        };
        // Interactive handlers return a request before doing work. Keep their
        // FIFO position through that decision, as for a sandbox prompt.
        let interactive = context.tool_context().is_parallel_execution()
            && spec
                .as_ref()
                .is_some_and(|s| s.behavior_flags.requires_user_interaction);
        let ripgrep = ripgrep.filter(|_| !matches!(preparation, ToolPreparation::Rejected));
        if let Some(ripgrep) = ripgrep {
            if let Some(outcome) = ripgrep
                .recover(&invocation, context.tool_context_mut(), self)
                .await
                .map_err(Self::execution_failure)?
            {
                return Ok(outcome);
            }
        }
        match preparation {
            ToolPreparation::Ready if !interactive => {
                context
                    .tool_context_mut()
                    .enter_handler()
                    .await
                    .map_err(Self::execution_failure)?;
            }
            ToolPreparation::Ready => {}
            ToolPreparation::RequiresApproval {
                params,
                request_fingerprint,
            } => {
                return Ok(ToolDispatchOutcome::pending_sandbox_approval(
                    invocation.tool_name,
                    params,
                    request_fingerprint,
                ));
            }
            ToolPreparation::Rejected => {
                return Ok(ToolDispatchOutcome::executed(
                    ToolOutputPayload::failure_structured(
                        "sandbox approval denied",
                        Some(serde_json::json!({
                            "error": "sandbox approval denied",
                            "error_kind": TalosToolErrorKind::PermissionRejection,
                            "gate_source": "sandbox_policy"
                        })),
                    ),
                ));
            }
        }
        match handler.handle(invocation, context).await {
            Ok(outcome) => Ok(outcome),
            Err(error) => Err(Self::execution_failure(error)),
        }
    }

    /// Build a context from execution state.
    pub fn build_context(
        &self,
        session_id: impl Into<String>,
        user_id: impl Into<String>,
        kernel_config: Option<Arc<AgentKernelConfig>>,
    ) -> ToolContext {
        let mut ctx = ToolContext::new_with_kernel_config(session_id, user_id, kernel_config)
            .with_catalog_snapshot(
                self.tool_catalog()
                    .specs()
                    .iter()
                    .map(|spec| crate::CatalogToolEntry {
                        public_name: spec.definition.name.clone(),
                        description: spec.definition.description.clone(),
                        deferred: matches!(spec.visibility, crate::spec::ToolVisibility::Deferred),
                        available: !matches!(
                            spec.visibility,
                            crate::spec::ToolVisibility::Disabled
                        ),
                        unavailable_reason: matches!(
                            spec.visibility,
                            crate::spec::ToolVisibility::Disabled
                        )
                        .then(|| "tool is currently unavailable in this environment".to_string()),
                    })
                    .collect(),
            );
        if let Some(control) = self.session_control.get() {
            ctx = ctx.with_session_control(control);
        }
        if let Some(control) = self.worktree_control.get() {
            ctx = ctx.with_worktree_control(control);
        }
        if let Some(store) = self.image_store.get() {
            ctx = ctx.with_image_store(store);
        }
        if let Some(control) = self.agent_control.get() {
            ctx = ctx.with_agent_control(control);
        }
        if let Some(control) = self.automation_control.get() {
            ctx = ctx.with_automation_control(control);
        }
        if let Some(reader) = self.memory_reader.get() {
            ctx = ctx.with_memory_reader(reader);
        }
        if let Some(writer) = self.user_workspace_memory_writer.get() {
            ctx = ctx.with_user_workspace_memory_writer(writer);
        }
        ctx
    }

    /// Configures the local Session discovery owner.
    pub fn set_session_control(&self, control: Arc<dyn crate::SessionControl>) {
        self.session_control.set(control);
        self.register(Arc::new(crate::tools::session::SessionTool));
    }

    /// Configures the local worktree owner.
    pub fn set_worktree_control(&self, control: Arc<dyn crate::WorktreeControl>) {
        self.worktree_control.set(control);
    }

    pub fn set_agent_control(&self, control: Arc<dyn AgentControl>) {
        self.agent_control.set(control);
    }

    /// Configures the application-owned Goal/Loop operation port.
    /// Runtime invocation composition may override it in ToolContext.
    pub fn set_automation_control(&self, control: Arc<dyn AutomationControl>) {
        self.automation_control.set(control);
    }

    pub fn set_image_store(&self, store: Arc<dyn crate::ToolImageStore>) {
        self.image_store.set(store);
    }

    pub fn set_memory_reader(&self, reader: Arc<dyn MemoryReader>) {
        self.memory_reader.set(reader);
    }

    /// Configures the application-owned User Workspace Memory mutation capability.
    pub fn set_user_workspace_memory_writer(&self, writer: Arc<dyn UserWorkspaceMemoryWriter>) {
        self.user_workspace_memory_writer.set(writer);
    }

    /// Update the policy for the registry.
    pub fn update_policy(&mut self, policy: ToolPolicy) {
        self.policy_checker = ToolPolicyChecker::new(policy);
    }

    /// Get current policy.
    pub fn get_policy(&self) -> &ToolPolicy {
        &self.policy_checker.policy
    }
}

impl ToolDefinitionProvider for ToolRegistry {
    fn get_tool_definitions(&self) -> Vec<ToolDefinition> {
        ToolRegistry::get_tool_definitions(self)
    }

    fn get_tool_selection(&self, request: &ToolSelectionRequest) -> ToolSelection {
        ToolRegistry::select_tools(self, request)
    }
}

impl ToolPromptProvider for ToolRegistry {
    fn prompt_tools(&self, request: &ToolSelectionRequest) -> ToolPromptCatalog {
        // Session activations change per-request definitions, never the base
        // prompt or its trim budget when a paused Turn is prepared again.
        let selection = self.select_with_activations(request, &BTreeSet::new());
        let entry = |spec: &RegisteredToolSpec| ToolPromptEntry {
            name: spec.definition.name.clone(),
            description: spec.definition.description.clone(),
        };
        ToolPromptCatalog {
            active: selection.visible_specs().into_iter().map(entry).collect(),
            deferred: selection.deferred_specs().iter().map(entry).collect(),
        }
    }
}

#[async_trait]
impl ToolExecutorPort for ToolRegistry {
    fn build_function_invocation(
        &self,
        call_id: String,
        tool_name: String,
        arguments: Value,
    ) -> TalosResult<ToolInvocation> {
        ToolRegistry::build_function_invocation(self, call_id, tool_name, arguments)
    }

    async fn execute_invocation_with_context(
        &self,
        invocation: ToolInvocation,
        context: ToolContext,
    ) -> ToolDispatchResult<ToolDispatchOutcome> {
        ToolRegistry::execute_invocation_with_context(self, invocation, context).await
    }

    fn tool_supports_parallel(&self, name: &str, workspace_roots: &[&std::path::Path]) -> bool {
        ToolRegistry::tool_supports_parallel(self, name, workspace_roots)
    }

    fn image_store(&self) -> Option<Arc<dyn crate::ToolImageStore>> {
        self.image_store.get()
    }

    fn tool_is_mutating(&self, name: &str) -> bool {
        ToolRegistry::tool_is_mutating(self, name)
    }

    fn build_context(
        &self,
        session_id: String,
        user_id: String,
        kernel_config: Option<Arc<AgentKernelConfig>>,
    ) -> ToolContext {
        ToolRegistry::build_context(self, session_id, user_id, kernel_config)
    }
}

impl ToolRuntime for ToolRegistry {}

impl Default for ToolRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
#[path = "registry/registry_tests.rs"]
mod tests;
