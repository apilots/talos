//! Bind the deferred tool directly to its local operation owner.
use crate::workspace::WorktreeService;
use std::path::PathBuf;
use std::sync::Arc;
use talos_tools::{CheckoutFuture, WorktreeControl, WorktreeUpdateStream};
use talos_types::WorktreeRequest;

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
#[path = "worktree_tests.rs"]
mod tests;
