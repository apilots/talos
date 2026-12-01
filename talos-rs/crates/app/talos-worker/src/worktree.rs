//! Bind the deferred tool directly to its Worker-local operation owner.
use std::sync::Arc;
use talos_service::WorkerWorktreeService;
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

/// Fence UI Git mutation against the gap between paused and durable admission.
pub(crate) fn guard_admission(
    mut execution: agent_protocol::AgentRunExecution,
    guard: tokio::sync::OwnedMutexGuard<()>,
) -> agent_protocol::AgentRunExecution {
    let agent_protocol::AgentAdmission { events, permit } = execution.admission;
    execution.admission = agent_protocol::AgentAdmission {
        events,
        permit: agent_protocol::AgentAdmissionPermit::new(async move {
            let result = permit.consume().await;
            drop(guard);
            result
        }),
    };
    execution
}

#[cfg(test)]
#[path = "worktree_tests.rs"]
mod tests;
