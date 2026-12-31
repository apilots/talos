//! Product Turn commands, authorization, delivery and settlement.

mod admission;
mod automation;
pub mod builtin_model;
mod compact;
mod completion;
mod work;
pub(crate) use work::decision_context;
mod context;
mod delivery;
mod destruction;
mod git_placement;
mod input;
mod interrupt;
mod notice;
pub(crate) mod queue;
mod recovery;
mod reflection;
pub mod resources;
mod retry;
mod service;
mod settlement;
mod side_chat;
mod start;
mod swarm;
mod timeline_writer;
mod title;
pub mod tools;
mod user_action_resume;

pub(crate) use context::{
    admission_conflict, retry_idempotency_key, start_turn_hash, turn_submission_hash,
    validate_retry_request, PreparedTurnSubmission, SettingsRefreshOutcome, StartTurnPatch,
    TurnRetryParams, TurnSubmission,
};
pub use context::{ExecutionAttachment, ExecutionCapabilities, JournalCapabilities};
#[cfg(test)]
pub(crate) use context::{ExecutionMode, TestExecutionCapabilities};
pub(crate) use delivery::DeliveryTracker;
pub(crate) use git_placement::PlacementAccepted;
pub use history::{ExecutionHistory, MAX_LOCAL_HISTORY_BYTES};
#[cfg(test)]
pub(crate) use queue::SessionMessageQueueService;
pub use reflection::kernel_memory_observer;
pub use resources::{ResourceBindings, SessionResources};
pub(crate) use service::TurnService;
pub use session_gate::SessionGate;
pub(crate) use start::await_admission;
pub(crate) use talos_harness::create_agent_harness;
#[cfg(any(test, feature = "test-support"))]
pub(crate) use talos_harness::fork_execution_history;
#[cfg(any(test, feature = "test-support"))]
pub(crate) use talos_harness::replay_admitted_run;
#[cfg(test)]
pub(crate) use talos_harness::BeforeGateReleaseHook;
pub use talos_harness::LocalResourceBinder;
pub(crate) use talos_harness::SessionMaintenance;
pub(crate) use talos_harness::{durable_state_with, session_instance_key, ExecutionCore};
pub(crate) use talos_harness::{history, session_gate};
pub(crate) use talos_harness::{
    subagent, BoundSession, MaintenanceBeforeCommit, QueueResourceBinder, TurnBeforeCommit,
};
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

#[cfg(test)]
mod subagent_control_tests;

#[cfg(test)]
mod worktree_approval_tests;
