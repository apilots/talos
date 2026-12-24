//! Bind the deferred tool directly to its local operation owner.
use std::path::PathBuf;
use std::sync::Arc;
use talos_tools::{CheckoutFuture, WorktreeControl, WorktreeUpdateStream};
use talos_types::WorktreeRequest;

mod context;
mod git_checkout;
mod naming;
mod placement;
mod policy;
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

pub(crate) struct WorktreeToolControl(pub Arc<WorktreeService>);

impl WorktreeControl for WorktreeToolControl {
    fn execute(&self, user_id: String, request: WorktreeRequest) -> WorktreeUpdateStream {
        self.0.execute(user_id, request)
    }
    fn current_checkout<'a>(&'a self, user_id: &'a str, session_id: &'a str) -> CheckoutFuture<'a> {
        Box::pin(self.0.current_checkout(user_id, session_id))
    }
}

#[cfg(test)]
mod worktree_tests;
