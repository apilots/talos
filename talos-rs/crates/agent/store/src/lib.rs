//! Worker-owned execution journal, memory index and recovery storage.

mod execution;
pub mod memory;
mod sqlite_helpers;

pub use execution::WorkerAutomationStore;
pub use execution::{
    ExecutionHistoryMessages, ExecutionTitleText, RecordRange, TurnLog, WorkerCallerSessionInfo,
    WorkerDeliveryAttribution, WorkerDeliveryAttributionRequester, WorkerDeliveryAuthor,
    WorkerDeliveryBoundary, WorkerDeliveryCausalOrigin, WorkerDeliveryContextResolution,
    WorkerDeliveryInput, WorkerDeliveryLimits, WorkerDeliveryPreparationOutcome,
    WorkerDeliveryPreparedContext, WorkerDeliveryPreparedSubmission, WorkerDeliveryReceipt,
    WorkerDeliveryReceiptStatus, WorkerDeliveryRequester, WorkerDeliveryReservationRequest,
    WorkerDeliverySubmissionOutcome, WorkerDeliveryTargetInfo, WorkerExecutionStore,
    WorkerPendingDeliveryHead, WorkerPrimarySessionEntry, WorkerPrimarySessionPage,
    WorkerSessionHistoryState, WorkerSessionListQuery, WorkerSessionPageCursor, WorkerSessionScope,
    WorktreeOperationRecord, WorktreeRemoval, TURN_LOG_SCHEMA_VERSION,
};

#[cfg(feature = "test-support")]
pub use execution::test_fixtures;
