mod facade;
pub(crate) mod file;
mod service;
mod types;

pub use service::EffectiveWorkspaceResolver;
pub use types::EffectiveUserWorkspace;

pub(crate) mod docs;
pub(crate) mod fs;
pub(crate) mod memory;
pub(crate) mod output_logs;
mod skills;
pub(crate) mod worktree;

pub use docs::WorkspaceDocService;
pub use memory::{MemoryService, UserWorkspaceMemoryService};
pub use output_logs::{validate_policy as validate_output_log_policy, OutputLogMaintenance};
pub(crate) use skills::select_system_skill;
pub use skills::{SkillRootsProvider, SkillsService};
pub use worktree::{WorktreeService, WorktreeToolControl};

mod manager;
pub use manager::Workspace;

pub(crate) fn environment_actor(
    context: &agent_protocol::EnvironmentContext,
) -> talos_error::TalosResult<talos_auth::Actor> {
    if context.user_id.trim().is_empty() {
        return Err(talos_error::TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "Execution actor cannot be empty",
        ));
    }
    Ok(talos_auth::Actor::regular(&context.user_id).with_username(context.username.clone()))
}
