//! Strictly stateless Agent Provider SPI, event pipeline, and routing contracts.
//!
//! This crate has zero persistence (`store` / `sqlx`) dependencies. Durable Turn
//! admission, event recording, checkpoints, settlement, and crash recovery live
//! in `talos-service` (`agent_harness`).

mod definition;
mod event_admission;
mod event_handle;
mod event_sink;
mod history;
mod provider;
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
pub use services::{
    AgentHarnessBinding, AgentHarnessServices, AgentTitleGenerator, AgentTurnFinalizer,
    AgentWorkspaceLock, AgentWorkspacePreparation, LocalTerminalObserver,
};

/// Internal runtime lookup key separating shared Provider instances from dedicated Agent instances.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ProviderInstanceKey {
    Shared(talos_types::AgentProviderKind),
    Agent(String),
}

impl ProviderInstanceKey {
    pub fn for_session(
        provider_kind: talos_types::AgentProviderKind,
        bound_agent_id: Option<&str>,
    ) -> Self {
        match bound_agent_id {
            Some(agent_id) => Self::Agent(agent_id.to_owned()),
            None => Self::Shared(provider_kind),
        }
    }
}

impl std::fmt::Display for ProviderInstanceKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Shared(provider) => write!(f, "shared:{provider}"),
            Self::Agent(agent_id) => write!(f, "agent:{agent_id}"),
        }
    }
}
