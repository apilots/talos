//! Agent execution framework and Provider SPI.
//!
//! This crate owns the in-process Harness, Provider/Session contracts, execution
//! context, and restricted capabilities. Product DTOs remain in `talos-agent-api`.

mod attachment;
mod definition;
mod error;
mod event_admission;
mod event_handle;
mod event_sink;
mod execution;
mod harness;
mod history;
mod provider;
mod router;
mod session_owner;

use std::sync::Arc;

#[cfg(any(test, feature = "test-support"))]
pub use harness::test_support;
use harness::Harness;

pub use agent_protocol::AgentEventReducer;
pub use agent_protocol::{
    AgentAdmission, AgentAdmissionPermit, AgentCapabilities, AgentContext, AgentFuture,
    AgentHarness, AgentInputParams, AgentInterruptParams, AgentProgressEventReceiver, AgentResult,
    AgentRunCheckpoint, AgentRunExecution, AgentRunIntent, AgentRunParams, AgentRunSettlement,
    AgentRunSettlementReceiver, AgentSessionContext, AgentUserActionKind, AgentUserContentKind,
};
pub use attachment::{AttachmentReader, ResolvedAttachment, TurnFileScope};
pub use definition::{AgentDefinition, AgentDefinitionLoader};
pub use error::AgentRunFailure;
pub use event_handle::{AgentMessageBlockHandle, AgentMessageHandle};
pub use event_sink::{AgentEventPipeline, AgentEventSink};
pub use execution::rpc::{AgentHarnessRpcAdapter, AgentInvocationResourceBinder};
pub use execution::{LocalResourceBinder, ResourceGuardFuture, WorkerExecution};
pub use history::{
    SessionHistoryReadParams, SessionHistoryReadTurn, SessionHistoryReader, SessionHistoryWindow,
};
pub use provider::{
    AgentOperationControl, AgentProvider, AgentSession, MemoryUsageObserver,
    SessionCompactionParams, SessionCompactionResult, SessionTurnInputDelivery,
    SessionTurnInputReceiver, SessionTurnParams, SessionTurnResult,
};
pub use router::AgentRouter;
pub use session_owner::{SessionLease, SessionOwner, SessionScanScope};

/// Compose one execution instance with its Provider, journal and host collaborators.
pub fn create_agent_harness<P>(
    agent_id: String,
    provider: P,
    execution_store: Arc<talos_store::execution::WorkerExecutionStore>,
    services: AgentHarnessServices,
) -> Arc<dyn AgentHarness>
where
    P: AgentProvider,
{
    Arc::new(Harness::new(agent_id, provider, execution_store).with_services(services))
}

mod services;
pub use services::{AgentHarnessBinding, AgentHarnessServices, LocalTerminalObserver};
