pub(crate) mod file;

mod service;
mod types;

pub use service::EffectiveWorkspaceResolver;
pub use types::EffectiveUserWorkspace;

pub(crate) mod fs;
mod memory;
mod skills;
mod user_workspace_memory;
mod workspace_docs;
pub(crate) mod worktree;
pub use fs::WorktreeService;
pub use memory::MemoryService;
pub use skills::{SkillRootsProvider, SkillsService};
pub use user_workspace_memory::UserWorkspaceMemoryService;
pub use workspace_docs::WorkspaceDocService;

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
