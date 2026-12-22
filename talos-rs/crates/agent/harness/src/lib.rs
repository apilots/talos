//! Strictly stateless Agent Provider SPI, event pipeline, and routing contracts.
//!
//! This crate has zero persistence (`store` / `sqlx`) dependencies. Durable Turn
//! admission, event recording, checkpoints, settlement, and crash recovery live
//! in `talos-service` (`turn_orchestrator`).

mod definition;
mod event_admission;
mod event_handle;
mod event_sink;
mod history;
mod provider;
mod router;
mod services;

pub use agent_protocol::AgentEventReducer;
pub use agent_protocol::{
    AgentAdmission, AgentAdmissionPermit, AgentCapabilities, AgentContext, AgentFuture,
    AgentHarness, AgentInputParams, AgentInterruptParams, AgentProgressEventReceiver, AgentResult,
    AgentRunCheckpoint, AgentRunExecution, AgentRunIntent, AgentRunParams, AgentRunSettlement,
    AgentRunSettlementReceiver, AgentSessionContext, AgentUserActionKind, AgentUserContentKind,
};
pub use definition::{AgentDefinition, AgentDefinitionLoader};
pub use event_handle::{AgentMessageBlockHandle, AgentMessageHandle};
pub use event_sink::{
    AgentEventPipeline, AgentEventReservation, AgentEventSink, ExecutionEventJournal,
    AGENT_PROGRESS_EVENT_CAPACITY,
};
pub use history::{
    SessionHistoryReadParams, SessionHistoryReadTurn, SessionHistoryReader, SessionHistoryWindow,
};
pub use provider::{
    AgentOperationControl, AgentProvider, AgentSession, MemoryUsageObserver,
    SessionCompactionParams, SessionCompactionResult, SessionTurnInputDelivery,
    SessionTurnInputReceiver, SessionTurnInputSender, SessionTurnParams, SessionTurnResult,
};
pub use router::AgentRouter;
pub use services::{
    AgentHarnessBinding, AgentHarnessServices, AgentTitleGenerator, AgentTurnFinalizer,
    AgentWorkspaceLock, AgentWorkspacePreparation, LocalTerminalObserver,
};
