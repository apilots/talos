//! Worker-owned resource catalog, execution journal, memory index and recovery storage.

mod execution;
pub mod memory;
pub mod profile;
mod sqlite_helpers;

pub use execution::WorkerAutomationStore;
pub use execution::{
    ExecutionHistoryMessages, ExecutionTitleText, PrimarySessionEntry, PrimarySessionPage,
    PrimarySessionState, RecordRange, SessionHistoryState, SessionListQuery, SessionPageCursor,
    SessionScope, TurnLog, WorkerExecutionStore, WorktreeOperationRecord, WorktreeRemoval,
    TURN_LOG_SCHEMA_VERSION,
};

#[cfg(feature = "test-support")]
pub use execution::test_fixtures;
