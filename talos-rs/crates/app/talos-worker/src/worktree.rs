//! Bind the deferred tool directly to its Worker-local operation owner.
use crate::workspace::WorkerWorktreeService;
use std::sync::Arc;
use talos_tools::{CheckoutFuture, WorktreeControl, WorktreeUpdateStream};
use talos_types::WorktreeRequest;

pub(crate) struct WorkerWorktreeToolControl(pub Arc<WorkerWorktreeService>);

impl WorktreeControl for WorkerWorktreeToolControl {
    fn execute(&self, user_id: String, request: WorktreeRequest) -> WorktreeUpdateStream {
        self.0.execute(user_id, request)
    }
    fn current_checkout<'a>(&'a self, user_id: &'a str, session_id: &'a str) -> CheckoutFuture<'a> {
        Box::pin(self.0.current_checkout(user_id, session_id))
    }
    fn checked_checkout<'a>(&'a self, user_id: &'a str, session_id: &'a str) -> CheckoutFuture<'a> {
        Box::pin(self.0.checked_checkout(user_id, session_id))
    }
}

#[cfg(test)]
#[path = "worktree_tests.rs"]
mod tests;
