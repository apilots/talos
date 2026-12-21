//! Worker-owned resource catalog, execution journal, memory index and recovery storage.

mod execution;
pub mod file;
pub mod memory;
pub mod profile;
mod sqlite_helpers;

pub use execution::WorkerAutomationStore;
pub use execution::{
    ExecutionHistoryMessages, ExecutionTitleText, PrimarySessionEntry, PrimarySessionPage,
    PrimarySessionState, RecordRange, SessionHistoryState, SessionListQuery, SessionPageCursor,
    SessionScope, TurnLog, WorkerExecutionStore, WorktreeOperationRecord, WorktreeRemoval,
    EXECUTION_ACTIVATION, EXECUTION_SCHEMA,
};

#[cfg(feature = "test-support")]
pub use execution::test_fixtures;
