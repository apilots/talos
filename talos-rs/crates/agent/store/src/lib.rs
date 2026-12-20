//! Worker-owned execution journal, memory index and recovery storage.

mod execution;
pub mod memory;
mod sqlite_helpers;

pub use execution::WorkerAutomationStore;
pub use execution::{
    ExecutionHistoryMessages, ExecutionTitleText, RecordRange, TurnLog, WorkerExecutionStore,
    WorkerPrimarySessionEntry, WorkerPrimarySessionPage, WorkerPrimarySessionState,
    WorkerSessionHistoryState, WorkerSessionListQuery, WorkerSessionPageCursor, WorkerSessionScope,
    WorktreeOperationRecord, WorktreeRemoval, TURN_LOG_SCHEMA_VERSION,
};

#[cfg(feature = "test-support")]
pub use execution::test_fixtures;
