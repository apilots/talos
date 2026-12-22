//! Bind the deferred tool directly to its Worker-local operation owner.
use crate::worker::workspace::WorkerWorktreeService;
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
}

#[cfg(any(feature = "acp-provisioning", feature = "acp-antigravity"))]
pub(crate) fn check_native_directory(
    home: &std::path::Path,
    session: &agent_protocol::AgentSessionContext,
    command: &talos_types::WorktreeCommand,
) -> talos_error::TalosResult<()> {
    use talos_types::{GitPlacement, WorktreeCommand};
    let target = match command {
        WorktreeCommand::Unbind => None,
        WorktreeCommand::Place {
            placement: GitPlacement::BindWorktree { checkout },
        } => Some(checkout.as_path()),
        _ => return Ok(()),
    };
    let root = talos_config::TalosPaths::from_home(home.to_owned())
        .data_dir
        .join("acp");
    talos_agent_provider_acp::check_working_directory_change(&root, session, target)
}

#[cfg(test)]
#[path = "worktree_tests.rs"]
mod tests;
