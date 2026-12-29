//! Share execution-owned placement with Kernel and ACP.
use std::path::PathBuf;
use std::sync::Arc;
use talos_tools::{CheckoutFuture, WorktreeControl};

mod approval;
mod context;
mod deferred;
mod git_checkout;
mod inventory;
mod inventory_cleanup;
mod naming;
mod placement;
mod policy;
mod relocation;
mod remove;
mod service;
pub(crate) mod target;

pub(crate) use context::inspect;
pub(in crate::workspace) use policy::{git, git_identity, linked_checkout, path_error};
pub use service::WorktreeService;

/// Injected directory-change permission check so Workspace stays independent of concrete Providers.
pub type DirectoryChangeCheck = Arc<
    dyn Fn(
            agent_protocol::AgentSessionContext,
            Option<PathBuf>,
        ) -> agent_protocol::AgentFuture<'static, talos_error::TalosResult<()>>
        + Send
        + Sync,
>;

impl WorktreeControl for WorktreeService {
    fn current_checkout<'a>(&'a self, user_id: &'a str, session_id: &'a str) -> CheckoutFuture<'a> {
        Box::pin(WorktreeService::current_checkout(self, user_id, session_id))
    }
}

#[cfg(test)]
mod inventory_edge_tests;
#[cfg(test)]
mod inventory_tests;
#[cfg(test)]
mod worktree_tests;
