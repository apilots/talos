//! Host collaborators installed once when assembling an Agent Harness.
use crate::{AgentContext, AgentDefinition, AgentFuture};
use agent_protocol::{AgentMemoryModelUsage, AgentSessionTitleParams, AgentSessionTitleResult};
use std::sync::{Arc, RwLock};
use talos_agent_api::{AgentEvent, AgentTurnRef};
use talos_error::TalosResult;

pub type LocalTerminalObserver = dyn Fn(AgentContext, AgentEvent) -> AgentFuture<'static, Vec<AgentMemoryModelUsage>>
    + Send
    + Sync;
pub type AgentWorkspaceLock =
    dyn Fn() -> AgentFuture<'static, TalosResult<talos_fs::FileLock>> + Send + Sync;
pub type AgentWorkspacePreparation =
    dyn Fn(AgentContext) -> AgentFuture<'static, TalosResult<()>> + Send + Sync;
pub type AgentTurnFinalizer = dyn Fn(AgentTurnRef) + Send + Sync;
pub type AgentTitleGenerator = dyn Fn(
        AgentSessionTitleParams,
    ) -> AgentFuture<'static, TalosResult<Option<AgentSessionTitleResult>>>
    + Send
    + Sync;

/// Trusted definition and configuration shared with the management publisher.
#[derive(Clone)]
pub struct AgentHarnessBinding {
    pub definition: Option<Arc<RwLock<AgentDefinition>>>,
    pub config: Arc<RwLock<talos_config::Config>>,
}

/// Concrete host dependencies; this object does not expose an execution API.
#[derive(Clone, Default)]
pub struct AgentHarnessServices {
    pub binding: Option<AgentHarnessBinding>,
    pub execution_gate: Option<Arc<tokio::sync::RwLock<()>>>,
    pub admission_gate: Option<Arc<tokio::sync::RwLock<bool>>>,
    pub workspace_lock: Option<Arc<AgentWorkspaceLock>>,
    pub prepare_workspace: Option<Arc<AgentWorkspacePreparation>>,
    pub finish_turn: Option<Arc<AgentTurnFinalizer>>,
    pub terminal_observer: Option<Arc<LocalTerminalObserver>>,
    pub generate_title: Option<Arc<AgentTitleGenerator>>,
    pub workspace_memory_reader: Option<Arc<dyn talos_memory::UserWorkspaceMemoryReader>>,
    pub workspace_memory_writer: Option<Arc<dyn talos_memory::UserWorkspaceMemoryWriter>>,
}
