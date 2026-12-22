pub mod automation;
mod execution;
pub mod file;
mod handoff;
pub mod memory;
pub mod migration;
pub mod node;
pub mod personal_agent;
pub mod profile;
pub mod project;
pub mod session;

mod sqlite_helpers;

pub use execution::WorkerAutomationStore;
pub use execution::{
    ExecutionHistoryMessages, ExecutionTitleText, PrimarySessionEntry, PrimarySessionPage,
    PrimarySessionState, RecordRange, SessionHistoryState, SessionListQuery, SessionPageCursor,
    SessionScope, TurnLog, WorkerExecutionStore, WorktreeOperationRecord, WorktreeRemoval,
    EXECUTION_ACTIVATION, EXECUTION_SCHEMA,
};
pub use sqlite_helpers::{in_memory_storage, in_memory_storage_with_max_connections};

#[cfg(test)]
extern crate self as talos_store;
#[cfg(any(test, feature = "test-support"))]
pub use execution::test_fixtures;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
