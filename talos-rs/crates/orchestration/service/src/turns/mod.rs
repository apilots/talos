//! Single Turn path: start, retry, input, interrupt, compaction, gate, admission,
//! delivery, recovery, private invocation, and scoped queue/subagent/tools.

mod admission;
mod automation;
mod bound;
pub mod builtin_model;
mod compact;
mod completion;
mod context;
mod delivery;
mod destruction;
mod dream;
pub(crate) mod driver;
mod git_placement;
pub mod history;
mod input;
mod interrupt;
pub(crate) mod invocation;
mod notice;
pub(crate) mod queue;
mod recovery;
mod reflection;
pub mod resources;
mod retry;
mod service;
pub mod session_gate;
mod settlement;
mod start;
pub(crate) mod subagent;
mod timeline_writer;
mod title;
pub mod tools;
mod user_action_resume;

#[cfg(any(test, feature = "test-support"))]
pub(crate) use admission::replay_admitted_run;
pub(crate) use bound::BoundSession;
#[cfg(any(test, feature = "test-support"))]
pub(crate) use context::BeforeGateReleaseHook;
#[cfg(test)]
pub(crate) use context::TestExecutionCapabilities;
pub(crate) use context::{
    admission_conflict, retry_idempotency_key, start_turn_hash, turn_submission_hash,
    validate_retry_request, ExecutionMode, MaintenanceBeforeCommit, PreparedTurnSubmission,
    QueueResourceBinder, SettingsRefreshOutcome, StartTurnPatch, TurnBeforeCommit, TurnRetryParams,
    TurnSubmission,
};
pub use context::{
    ExecutionAttachment, ExecutionCapabilities, JournalCapabilities, LocalExecutionPort,
    LocalResourceBinder,
};
pub(crate) use delivery::DeliveryTracker;
pub(crate) use driver::{durable_state_with, session_instance_key, ExecutionCore};
pub(crate) use git_placement::PlacementAccepted;
pub use history::{ExecutionHistory, MAX_LOCAL_HISTORY_BYTES};
pub(crate) use invocation::create_agent_harness;
#[cfg(test)]
pub(crate) use queue::SessionMessageQueueService;
#[cfg(any(test, feature = "test-support"))]
pub(crate) use recovery::fork_execution_history;
pub(crate) use recovery::SessionMaintenance;
pub use reflection::kernel_memory_observer;
pub use resources::{ResourceBindings, SessionResources};
pub(crate) use service::TurnService;
pub use session_gate::SessionGate;
pub(crate) use start::await_admission;
pub use tools::SessionToolControl;

pub(crate) use agent_protocol::{
    completed_agent_user_input, completed_user_action_message, validate_active_turn_input,
    validate_user_input,
};

#[cfg(test)]
#[path = "turn_tests.rs"]
mod tests;

#[cfg(test)]
mod admission_recovery_tests;
#[cfg(test)]
mod bound_tests;
#[cfg(test)]
mod compaction_tests;
#[cfg(test)]
mod first_turn_rollback_tests;
#[cfg(test)]
pub(crate) mod git_placement_tests;
#[cfg(test)]
mod interrupt_queue_tests;
#[cfg(test)]
mod maintenance_tests;
#[cfg(test)]
mod turn_interrupt_tests;
