//! Host collaborators installed once when assembling an Agent Harness.
use crate::{AgentContext, AgentDefinition, AgentFuture};
use agent_protocol::AgentMemoryModelUsage;
use std::sync::{Arc, RwLock};
use talos_agent_api::{AgentEvent, AgentMessage, AgentTurnRef};
use talos_error::TalosResult;

pub type LocalTerminalObserver = dyn Fn(AgentContext, AgentEvent) -> AgentFuture<'static, Vec<AgentMemoryModelUsage>>
    + Send
    + Sync;
pub type AgentWorkspaceLock =
    dyn Fn() -> AgentFuture<'static, TalosResult<talos_fs::FileLock>> + Send + Sync;
pub type AgentWorkspacePreparation =
    dyn Fn(AgentContext) -> AgentFuture<'static, TalosResult<()>> + Send + Sync;
pub type PrimaryPrompt = dyn for<'a> Fn(
        &'a AgentContext,
        Option<&'a agent_protocol::AgentInputOrigin>,
        Option<&'a talos_types::AutomationTurnOrigin>,
        AgentMessage,
    ) -> AgentFuture<'a, TalosResult<AgentMessage>>
    + Send
    + Sync;
pub type WorkPrompt =
    fn(&agent_protocol::AgentInputOrigin, AgentMessage) -> TalosResult<AgentMessage>;
pub type AgentTurnFinalizer = dyn Fn(AgentTurnRef) + Send + Sync;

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
    pub retired: Option<Arc<std::sync::atomic::AtomicBool>>,
    pub workspace_lock: Option<Arc<AgentWorkspaceLock>>,
    pub prepare_workspace: Option<Arc<AgentWorkspacePreparation>>,
    pub finish_turn: Option<Arc<AgentTurnFinalizer>>,
    pub primary_prompt: Option<Arc<PrimaryPrompt>>,
    pub work_prompt: Option<WorkPrompt>,
    pub terminal_observer: Option<Arc<LocalTerminalObserver>>,
}
