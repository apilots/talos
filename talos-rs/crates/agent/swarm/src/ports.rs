//! Capabilities the Swarm engine needs from its host. Product storage, node discovery,
//! and transport do not implement Swarm policy and are not dependencies of the engine.

use std::path::PathBuf;

use async_trait::async_trait;
use talos_agent_api::{AgentEvent, AgentTurnRef, TimelineSystemNotice};
use talos_auth::Actor;
use talos_error::TalosResult;
use talos_types::{
    AgentPath, ModelSelection, SessionConf, SessionUsage, WorktreeCommand, WorktreeResult,
};

/// The execution-relevant part of a Session; never a history or product projection.
#[derive(Clone, Debug)]
pub struct SwarmSession {
    pub id: String,
    pub user_id: String,
    pub agent_id: String,
    pub execution_node_id: String,
    pub workspace_id: String,
    pub conf: SessionConf,
    pub current_directory: Option<PathBuf>,
    pub usage: SessionUsage,
    pub latest_turn_seq: u64,
}

#[async_trait]
pub trait SwarmSessionPort: Send + Sync {
    async fn load_session(&self, actor: &Actor, id: &str) -> TalosResult<SwarmSession>;
    async fn load_subagent_history(
        &self,
        actor: &Actor,
        id: &str,
        expected_root: &str,
    ) -> TalosResult<SwarmSession>;
    async fn load_record(&self, id: &str) -> TalosResult<Option<SwarmSession>>;
    async fn ensure_execution_supported(&self, id: &str) -> TalosResult<()>;
    async fn effective_model(&self, session: &SwarmSession) -> TalosResult<ModelSelection>;
    async fn kernel_provider_available(&self, session: &SwarmSession) -> TalosResult<bool>;
    async fn count_child_sessions(&self, root_id: &str, limit: usize) -> TalosResult<usize>;
    async fn stage_child(
        &self,
        parent: &SwarmSession,
        turn: AgentTurnRef,
        path: AgentPath,
        parent_model: ModelSelection,
        member_model: Option<ModelSelection>,
    ) -> TalosResult<SwarmSession>;
    async fn delete_subagent_session(&self, session: SwarmSession) -> TalosResult<()>;
    async fn set_member_model(
        &self,
        session: &SwarmSession,
        model: &ModelSelection,
    ) -> TalosResult<Option<SwarmSession>>;
    async fn resolve_working_directory(
        &self,
        session: &SwarmSession,
    ) -> TalosResult<Option<PathBuf>>;
    async fn run_worktree_command(
        &self,
        session: &SwarmSession,
        command: WorktreeCommand,
        operation_id: String,
    ) -> TalosResult<WorktreeResult>;
}

#[async_trait]
pub trait SwarmTimelinePort: Send + Sync {
    async fn get_active_turn(&self, id: &str) -> TalosResult<Option<String>>;
    async fn get_latest_terminal_event(&self, id: &str) -> TalosResult<Option<AgentEvent>>;
    async fn publish_notice(&self, notice: TimelineSystemNotice) -> TalosResult<()>;
}

/// Ordinary host effects for the single Worker which owns this engine.
pub struct SwarmRuntimePorts {
    pub sessions: std::sync::Arc<dyn SwarmSessionPort>,
    pub turns: std::sync::Arc<dyn crate::SwarmTurnPort>,
    pub timeline: std::sync::Arc<dyn SwarmTimelinePort>,
    pub max_active_subagent_turns: std::num::NonZeroU32,
}
