//! Stateful local execution over the shared Store and stateless Provider SPI.
mod admission;
mod bound;
mod context;
mod dream;
mod driver;
pub mod history;
mod instances;
mod invocation;
pub mod queue;
mod recovery;
pub mod resources;
pub mod session_gate;
mod settlement;
pub mod subagent;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;

pub use admission::{AdmittedRun, Completion};
pub use bound::BoundSession;
pub use context::{
    LocalResourceBinder, MaintenanceBeforeCommit, QueueResourceBinder, SessionExecutionOwnership,
    TurnBeforeCommit,
};
pub use driver::{execution_unavailable, session_instance_key, ExecutionCore};
pub use instances::InstanceHarnesses;
pub use invocation::create_agent_harness;
pub use recovery::{durable_state_with, while_running, SessionMaintenance};
pub use session_gate::SessionGate;
pub use settlement::TurnCleanupState;
use std::sync::Arc;
#[cfg(any(test, feature = "test-support"))]
pub use {
    admission::replay_admitted_run,
    context::BeforeGateReleaseHook,
    recovery::{fork_execution_history, read_events_from},
};

type RunConsumer =
    dyn Fn(AdmittedRun) -> agent_protocol::AgentFuture<'static, Completion> + Send + Sync;

type SideProgress = dyn Fn(
        agent_protocol::AgentSessionContext,
        u64,
    ) -> agent_protocol::AgentFuture<'static, talos_error::TalosResult<String>>
    + Send
    + Sync;

/// Scoped handle over the shared gate, journal and queue. No consumer is
/// retained by a Provider, the registry or the queue between invocations.
#[derive(Clone)]
pub struct Execution {
    core: ExecutionCore,
    queue: queue::TurnQueue,
    consume: Arc<RunConsumer>,
    side_progress: Option<Arc<SideProgress>>,
}
impl Execution {
    pub fn new(
        core: ExecutionCore,
        queue: queue::TurnQueue,
        consume: Arc<RunConsumer>,
        side_progress: Option<Arc<SideProgress>>,
    ) -> Self {
        Self {
            core,
            queue,
            consume,
            side_progress,
        }
    }
}
