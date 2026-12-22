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
pub use fs::WorkerWorktreeService;
pub use memory::MemoryService;
pub use skills::SkillsService;
pub use user_workspace_memory::UserWorkspaceMemoryService;
pub use workspace_docs::WorkspaceDocService;

mod manager;
pub use manager::Workspace;
