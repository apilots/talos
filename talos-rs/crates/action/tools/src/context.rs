use dashmap::DashMap;
use futures_util::future::{BoxFuture, FutureExt, Shared};
use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use talos_config::AgentKernelConfig;
use talos_memory::{MemoryReader, MemoryScope, UserWorkspaceMemoryWriter};
use talos_tools_sandbox::{ToolFileSystemHandle, ToolSandboxEnvironment, ToolSandboxPermit};
use talos_types::{UserActionResponse, UserPermissionMode};

use crate::state::{
    get_session_tool_state, CatalogToolEntry, ContentReplacementState, DeferredToolState,
    ReadFileStateStore, SessionToolState, TaskStateEntry, TaskStateStore, ToolCatalogState,
    ToolResultBudgetState,
};
use crate::CommandRiskAssessor;
use crate::{AgentControl, AutomationControl, ToolEnvironment};

/// Classifies best-effort progress emitted while a tool is still running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolProgressKind {
    Status,
    Stdout,
    Stderr,
}

/// A best-effort progress event produced by a tool runtime before final output is available.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolProgressEvent {
    pub kind: ToolProgressKind,
    pub text: String,
}

/// Emits tool progress into the owning runtime without coupling tools to a transport.
#[derive(Clone)]
pub struct ToolProgressEmitter {
    sink: Arc<dyn Fn(ToolProgressEvent) + Send + Sync>,
}

/// Narrow Run cancellation facade projected by Agent Kernel.
#[derive(Clone)]
pub struct InvocationCancellation {
    requested: Shared<BoxFuture<'static, ()>>,
}

impl InvocationCancellation {
    /// Build a Tool projection from an orchestration-owned cancellation signal.
    pub fn new(requested: impl Future<Output = ()> + Send + 'static) -> Self {
        Self {
            requested: requested.boxed().shared(),
        }
    }

    /// Wait until cancellation is requested for the owning Run.
    pub async fn requested(&self) {
        self.requested.clone().await;
    }
}

pub(crate) async fn wait_for_cancellation(cancellation: Option<InvocationCancellation>) {
    match cancellation {
        Some(cancellation) => cancellation.requested().await,
        None => std::future::pending().await,
    }
}

impl ToolProgressEmitter {
    pub fn new(sink: impl Fn(ToolProgressEvent) + Send + Sync + 'static) -> Self {
        Self {
            sink: Arc::new(sink),
        }
    }

    pub fn emit(&self, event: ToolProgressEvent) {
        (self.sink)(event);
    }
}

impl fmt::Debug for ToolProgressEmitter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ToolProgressEmitter")
    }
}

#[derive(Clone)]
enum ProjectRoot {
    Available(PathBuf),
    UnavailableCheckout(PathBuf),
}

/// Per-invocation read-time filter and projection for `ToolSearch` catalog entries.
pub type ToolSearchFilter = fn(&mut crate::CatalogToolEntry) -> bool;

/// Execution context passed to tools.
#[derive(Clone)]
pub struct ToolContext {
    session_id: String,
    turn_id: Option<String>,
    session_kind: Option<talos_types::SessionKind>,
    provider_kind: Option<talos_types::AgentProviderKind>,
    bound_agent_id: Option<String>,
    user_id: String,
    project_root: Option<ProjectRoot>,
    user_action_responses: Arc<DashMap<String, UserActionResponse>>,
    sandbox_approval_fingerprints: Arc<DashMap<String, String>>,
    current_call_id: Option<String>,
    kernel_config: Option<Arc<AgentKernelConfig>>,
    agent_control: Option<Arc<dyn AgentControl>>,
    automation_control: Option<Arc<dyn AutomationControl>>,
    session_control: Option<Arc<dyn crate::SessionControl>>,
    worktree_control: Option<Arc<dyn crate::WorktreeControl>>,
    memory_reader: Option<Arc<dyn MemoryReader>>,
    image_store: Option<Arc<dyn crate::ToolImageStore>>,
    browser_uploads: Vec<talos_types::ToolInputFile>,
    user_workspace_memory_writer: Option<Arc<dyn UserWorkspaceMemoryWriter>>,
    memory_scope: Option<MemoryScope>,
    session_state: Arc<SessionToolState>,
    tool_search_filter: Option<ToolSearchFilter>,
    progress_emitter: Option<ToolProgressEmitter>,
    sandbox_user_permission_mode: UserPermissionMode,
    sandbox_environment: Option<ToolSandboxEnvironment>,
    sandbox_permit: Option<ToolSandboxPermit>,
    tool_environment: Option<Arc<ToolEnvironment>>,
    command_risk_assessor: Option<Arc<dyn CommandRiskAssessor>>,
    cancellation: Option<InvocationCancellation>,
    parallel_execution: bool,
    dispatch_gate: Option<Shared<BoxFuture<'static, ()>>>,
}

macro_rules! option_accessors {
    (
        clone { $($(#[$c_meta:meta])* $c_field:ident => $c_set:ident : $c_ty:ty;)* }
        ref { $($(#[$r_meta:meta])* $r_field:ident => $r_set:ident : $r_ty:ty;)* }
        str { $($(#[$s_meta:meta])* $s_field:ident => $s_set:ident;)* }
    ) => {
        $(
            $(#[$c_meta])*
            pub fn $c_set(mut self, value: $c_ty) -> Self {
                self.$c_field = Some(value);
                self
            }

            pub fn $c_field(&self) -> Option<$c_ty> {
                self.$c_field.clone()
            }
        )*
        $(
            $(#[$r_meta])*
            pub fn $r_set(mut self, value: $r_ty) -> Self {
                self.$r_field = Some(value);
                self
            }

            pub fn $r_field(&self) -> Option<&$r_ty> {
                self.$r_field.as_ref()
            }
        )*
        $(
            $(#[$s_meta])*
            pub fn $s_set(mut self, value: impl Into<String>) -> Self {
                self.$s_field = Some(value.into());
                self
            }

            pub fn $s_field(&self) -> Option<&str> {
                self.$s_field.as_deref()
            }
        )*
    };
}

macro_rules! dashmap_accessors {
    ($($field:ident : $val:ty => $set:ident / $get:ident;)*) => {
        $(
            pub fn $set(&self, call_id: impl Into<String>, value: impl Into<$val>) {
                self.$field.insert(call_id.into(), value.into());
            }

            pub fn $get(&self, call_id: &str) -> Option<$val> {
                self.$field.get(call_id).map(|entry| entry.value().clone())
            }
        )*
    };
}

impl ToolContext {
    pub fn new(session_id: impl Into<String>, user_id: impl Into<String>) -> Self {
        Self::new_with_kernel_config(session_id, user_id, None)
    }

    pub fn new_with_kernel_config(
        session_id: impl Into<String>,
        user_id: impl Into<String>,
        kernel_config: Option<Arc<AgentKernelConfig>>,
    ) -> Self {
        let session_id = session_id.into();
        let sandbox_user_permission_mode = kernel_config
            .as_ref()
            .map(|config| {
                UserPermissionMode::from(&config.tools.sandbox_policy.user_permission_mode)
            })
            .unwrap_or_default();
        Self {
            session_id: session_id.clone(),
            turn_id: None,
            session_kind: None,
            provider_kind: None,
            bound_agent_id: None,
            user_id: user_id.into(),
            project_root: None,
            user_action_responses: Arc::new(DashMap::new()),
            sandbox_approval_fingerprints: Arc::new(DashMap::new()),
            current_call_id: None,
            kernel_config,
            agent_control: None,
            automation_control: None,
            session_control: None,
            worktree_control: None,
            memory_reader: None,
            image_store: None,
            browser_uploads: Vec::new(),
            user_workspace_memory_writer: None,
            memory_scope: None,
            session_state: get_session_tool_state(&session_id),
            tool_search_filter: None,
            progress_emitter: None,
            sandbox_user_permission_mode,
            sandbox_environment: None,
            sandbox_permit: None,
            tool_environment: None,
            command_risk_assessor: None,
            cancellation: None,
            parallel_execution: false,
            dispatch_gate: None,
        }
    }

    pub(crate) fn bind_tool_environment(&mut self, environment: Arc<ToolEnvironment>) {
        self.tool_environment = Some(environment);
    }

    pub(crate) fn tool_search_path(&self) -> crate::environment::ToolSearchPath {
        let roots: Vec<_> = self
            .sandbox_environment()
            .into_iter()
            .flat_map(|environment| {
                environment
                    .workspace_roots
                    .iter()
                    .map(|root| root.as_path())
            })
            .chain(self.available_root())
            .chain(
                self.kernel_config()
                    .map(|config| Path::new(&config.workspace_dir)),
            )
            .collect();
        match self.tool_environment.as_deref() {
            Some(environment) => environment.search_path(&roots),
            None => ToolEnvironment::inherited().search_path(&roots),
        }
    }

    /// Complete ordered policy admission before entering the handler.
    pub fn with_dispatch_gate(mut self, gate: impl Future<Output = ()> + Send + 'static) -> Self {
        self.dispatch_gate = Some(gate.boxed().shared());
        self
    }

    pub(crate) async fn enter_handler(&mut self) -> talos_error::TalosResult<()> {
        let Some(gate) = self.dispatch_gate.take() else {
            return Ok(());
        };
        tokio::select! {
            biased;
            () = wait_for_cancellation(self.cancellation()) => Err(talos_error::TalosError::new(
                talos_error::ErrorCode::Cancelled, "Tool dispatch was cancelled",
            )),
            () = gate => Ok(()),
        }
    }

    /// Marks this call as running alongside other calls in the same Turn.
    pub fn with_parallel_execution(mut self) -> Self {
        self.parallel_execution = true;
        self
    }

    pub(crate) fn missing_ripgrep(&self) -> talos_error::TalosError {
        ToolEnvironment::missing_ripgrep(
            self.tool_environment
                .as_deref()
                .is_some_and(ToolEnvironment::packaged_ripgrep),
        )
    }

    pub(crate) fn is_parallel_execution(&self) -> bool {
        self.parallel_execution
    }

    option_accessors! {
        clone {
            session_control => with_session_control : Arc<dyn crate::SessionControl>;
            worktree_control => with_worktree_control : Arc<dyn crate::WorktreeControl>;
            /// Attaches the application-owned child Session control port.
            agent_control => with_agent_control : Arc<dyn AgentControl>;
            /// Attaches the invocation-owned Goal/Loop operation port.
            automation_control => with_automation_control : Arc<dyn AutomationControl>;
            memory_reader => with_memory_reader : Arc<dyn MemoryReader>;
            /// Attaches the application-owned User Workspace Memory mutation capability.
            user_workspace_memory_writer => with_user_workspace_memory_writer : Arc<dyn UserWorkspaceMemoryWriter>;
            progress_emitter => with_progress_emitter : ToolProgressEmitter;
            tool_search_filter => with_tool_search_filter : ToolSearchFilter;
            command_risk_assessor => with_command_risk_assessor : Arc<dyn CommandRiskAssessor>;
            /// Attach cancellation scoped to the owning Agent Run.
            cancellation => with_cancellation : InvocationCancellation;
        }
        ref {
            session_kind => with_session_kind : talos_types::SessionKind;
            provider_kind => with_provider_kind : talos_types::AgentProviderKind;
            memory_scope => with_memory_scope : MemoryScope;
            /// Attaches the Runtime-resolved filesystem and execution boundary for Sandbox policy.
            sandbox_environment => with_sandbox_environment : ToolSandboxEnvironment;
        }
        str {
            turn_id => with_turn_id;
            /// Attaches the optional owning Agent ID when executing a dedicated Agent conversation.
            bound_agent_id => with_bound_agent_id;
        }
    }

    pub fn with_browser_uploads(mut self, files: Vec<talos_types::ToolInputFile>) -> Self {
        self.browser_uploads = files;
        self
    }

    pub fn browser_upload(&self, id: &str) -> Option<talos_types::ToolInputFile> {
        self.browser_uploads
            .iter()
            .find(|file| file.file_id == id)
            .cloned()
    }

    pub fn with_image_store(mut self, store: Arc<dyn crate::ToolImageStore>) -> Self {
        self.image_store = Some(store);
        self
    }

    pub fn image_store(&self) -> talos_error::TalosResult<&dyn crate::ToolImageStore> {
        self.image_store.as_deref().ok_or_else(|| {
            talos_error::TalosError::new(
                talos_error::ErrorCode::UnsupportedMediaType,
                "Tool image storage is unavailable.",
            )
        })
    }

    pub fn with_project_root(mut self, project_root: impl Into<PathBuf>) -> Self {
        self.project_root = Some(ProjectRoot::Available(project_root.into()));
        self
    }

    pub fn project_root(&self) -> Option<PathBuf> {
        self.available_root().map(Path::to_owned)
    }

    fn available_root(&self) -> Option<&Path> {
        match &self.project_root {
            Some(ProjectRoot::Available(path)) => Some(path),
            _ => None,
        }
    }

    pub fn with_unavailable_checkout(mut self, path: PathBuf) -> Self {
        self.project_root = Some(ProjectRoot::UnavailableCheckout(path));
        self
    }

    pub fn unavailable_checkout(&self) -> Option<&Path> {
        match &self.project_root {
            Some(ProjectRoot::UnavailableCheckout(path)) => Some(path),
            _ => None,
        }
    }

    /// Overrides the configured sandbox permission mode for this tool invocation context.
    pub fn with_sandbox_user_permission_mode(mut self, mode: UserPermissionMode) -> Self {
        self.sandbox_user_permission_mode = mode;
        self
    }

    pub fn with_catalog_snapshot(self, entries: Vec<CatalogToolEntry>) -> Self {
        self.tool_catalog_state().replace(entries);
        self
    }

    pub fn anonymous() -> Self {
        Self::new("anonymous-session", "anonymous-user")
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn user_id(&self) -> &str {
        &self.user_id
    }

    pub fn kernel_config(&self) -> Option<&AgentKernelConfig> {
        self.kernel_config.as_deref()
    }

    pub fn trusted_caller(
        &self,
        code: talos_error::ErrorCode,
        message: &'static str,
    ) -> talos_error::TalosResult<talos_types::AgentCaller> {
        let turn_id = self.turn_id().filter(|value| !value.trim().is_empty());
        let provider_kind = self.provider_kind().copied();
        let bound_agent_id = self
            .bound_agent_id()
            .filter(|value| !value.trim().is_empty())
            .map(str::to_owned);
        match (turn_id, provider_kind) {
            (Some(turn_id), Some(provider_kind)) if !self.session_id.trim().is_empty() => {
                Ok(talos_types::AgentCaller {
                    session_id: self.session_id.clone(),
                    turn_id: turn_id.to_owned(),
                    provider_kind,
                    bound_agent_id,
                })
            }
            _ => Err(talos_error::TalosError::new(code, message)),
        }
    }

    pub(crate) fn require_memory_reader_and_scope(
        &self,
        tool_name: &str,
    ) -> talos_error::TalosResult<(Arc<dyn MemoryReader>, &MemoryScope)> {
        let reader = self.memory_reader().ok_or_else(|| {
            talos_error::TalosError::new(
                talos_error::ErrorCode::ToolExecutionFailed,
                format!("{tool_name} requires memory access"),
            )
        })?;
        let scope = self.memory_scope().ok_or_else(|| {
            talos_error::TalosError::new(
                talos_error::ErrorCode::ToolExecutionFailed,
                format!("{tool_name} requires a memory scope"),
            )
        })?;
        Ok((reader, scope))
    }

    dashmap_accessors! {
        user_action_responses: UserActionResponse => set_user_action_response / get_user_action_response;
        sandbox_approval_fingerprints: String => set_sandbox_approval_fingerprint / get_sandbox_approval_fingerprint;
    }

    pub(crate) fn clear_sandbox_approval(&self, call_id: &str) {
        self.sandbox_approval_fingerprints.remove(call_id);
        self.user_action_responses.remove(call_id);
    }

    pub fn current_call_id(&self) -> Option<&str> {
        self.current_call_id.as_deref()
    }

    pub(crate) fn bind_current_call_id(&mut self, call_id: impl Into<String>) {
        self.current_call_id = Some(call_id.into());
    }

    pub fn read_file_state(&self) -> &ReadFileStateStore {
        &self.session_state.read_files
    }

    pub fn task_state_store(&self) -> &TaskStateStore {
        &self.session_state.tasks
    }

    pub fn deferred_tool_state(&self) -> &DeferredToolState {
        &self.session_state.deferred_tools
    }

    pub fn result_budget_state(&self) -> &ToolResultBudgetState {
        &self.session_state.result_budget
    }

    pub fn tool_catalog_state(&self) -> &ToolCatalogState {
        &self.session_state.catalog
    }

    pub fn content_replacement_state(&self) -> &ContentReplacementState {
        &self.session_state.content_replacement
    }

    pub fn sandbox_user_permission_mode(&self) -> UserPermissionMode {
        self.sandbox_user_permission_mode
    }

    pub fn replace_tasks(&self, tasks: Vec<TaskStateEntry>) {
        self.task_state_store().replace(tasks);
    }

    /// Emits a best-effort progress event for interactive clients.
    pub fn emit_progress(&self, kind: ToolProgressKind, text: impl Into<String>) {
        if let Some(emitter) = &self.progress_emitter {
            emitter.emit(ToolProgressEvent {
                kind,
                text: text.into(),
            });
        }
    }

    pub(crate) fn bind_sandbox_permit(&mut self, permit: ToolSandboxPermit) {
        self.sandbox_permit = Some(permit);
    }

    pub(crate) fn sandbox_permit(&self) -> talos_error::TalosResult<&ToolSandboxPermit> {
        self.sandbox_permit.as_ref().ok_or_else(|| {
            talos_error::TalosError::internal(
                "tool runtime requires an invocation-bound sandbox permit",
            )
        })
    }

    pub(crate) fn sandbox_file_system(&self) -> talos_error::TalosResult<ToolFileSystemHandle> {
        self.sandbox_permit()?.file_system().map_err(|error| {
            talos_error::TalosError::internal_with_source(
                "failed to bind invocation sandbox filesystem; technical details were withheld.",
                error,
            )
        })
    }
}

impl Default for ToolContext {
    fn default() -> Self {
        Self::anonymous()
    }
}

#[cfg(test)]
#[path = "context_tests.rs"]
mod tests;
