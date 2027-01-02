use std::future::Future;
use std::pin::Pin;

use tokio::sync::{mpsc, oneshot};

use talos_agent_api::{
    AgentEvent, AgentMessage, AgentMessageBlockContent, AgentMessageRole, AgentMessageStatus,
    AgentRunMetrics, AgentTurnRef, AgentUserContent,
};
use talos_error::TalosError;

use crate::{AgentContext, AgentResult};

type AgentPermitFuture = Pin<Box<dyn Future<Output = AgentResult<()>> + Send + 'static>>;

/// Execution-owned execution intent. Provider recovery state never crosses this boundary.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentRunIntent {
    Start,
    Retry { retry_of_message_id: String },
    RespondUserAction,
}

/// Local provenance on a committed input. Never accepted over Start or Input RPC.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SessionInputOrigin {
    pub history: talos_types::SessionHistoryInput,
    pub fingerprint: String,
    pub visited: Vec<String>,
    pub hops: u8,
    pub target_session_id: String,
    pub target_generation: u64,
    pub caller: Option<(AgentTurnRef, u64)>,
    pub source: Option<(AgentTurnRef, u64)>,
}

/// Trusted local delivery identity, supplied by the product after a committed decision.
/// A message from the public protocol can never set this field.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AgentInputOrigin {
    pub operation_id: String,
    pub request_id: String,
    pub sender: String,
    pub revision: u64,
}

/// A committed parent prefix with no resumable execution state.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ForkContext {
    pub source: AgentTurnRef,
    pub generation: u64,
    pub last_sequence: u64,
    pub messages: Vec<AgentMessage>,
}

/// Trusted local creation metadata. Follow-ups never carry this capability.
#[derive(Debug, Clone, PartialEq)]
pub struct ChildStart {
    pub inherited: Option<ForkContext>,
}

/// Domain input for one logical Agent Turn.
/// The execution runtime resolves waiting state, checkpoints and Provider continuation locally.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentRunParams {
    /// Only the initial child admission carries this privately staged log record.
    #[serde(skip)]
    pub child_start: Option<std::sync::Arc<ChildStart>>,
    pub subagent_limit: Option<std::num::NonZeroU32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_input: Option<SessionInputOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_origin: Option<AgentInputOrigin>,
    pub command: Option<AgentCommandIdentity>,
    pub automation_origin: Option<talos_types::AutomationTurnOrigin>,
    pub context: AgentContext,
    pub input: AgentMessage,
    pub intent: AgentRunIntent,
}

impl AgentRunParams {
    /// Return the one typed response without consulting any product projection.
    pub fn user_action_response(&self) -> Option<(&str, &talos_types::UserActionResponse)> {
        self.input.user_action_response()
    }

    /// Validate boundary invariants before Harness admission.
    pub fn validate(&self) -> AgentResult<()> {
        if self.input.turn_id != self.context.turn_id {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Agent input turn_id does not match AgentContext identity",
            ));
        }
        if self.input.role != AgentMessageRole::User
            || self.input.status != AgentMessageStatus::Completed
        {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Agent run input must be one completed User message",
            ));
        }
        match &self.intent {
            AgentRunIntent::Retry {
                retry_of_message_id,
            } if retry_of_message_id.trim().is_empty()
                || self.automation_origin.is_some()
                || !self.command.as_ref().is_some_and(|cmd| {
                    cmd.command == talos_types::IdempotentCommand::TurnSubmission
                }) =>
            {
                return Err(TalosError::new(
                    talos_error::ErrorCode::InvalidRequest,
                    "Retry requires a source message and a Turn submission command",
                ));
            }
            AgentRunIntent::Start | AgentRunIntent::Retry { .. } => {
                if self.input.blocks.iter().any(|block| {
                    matches!(
                        block.content,
                        AgentMessageBlockContent::UserContent(
                            AgentUserContent::UserActionResponse { .. }
                        )
                    )
                }) {
                    return Err(TalosError::new(
                        talos_error::ErrorCode::InvalidRequest,
                        "A UserAction response requires its execution intent",
                    ));
                }
            }
            AgentRunIntent::RespondUserAction => {
                if self
                    .user_action_response()
                    .is_none_or(|(id, _)| id.is_empty())
                {
                    return Err(TalosError::new(
                        talos_error::ErrorCode::InvalidRequest,
                        "Responding to a UserAction requires one identified response",
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Parameters for delivering accepted input to one exact live invocation.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AgentInputParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_input: Option<SessionInputOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_origin: Option<AgentInputOrigin>,
    pub command: Option<AgentCommandIdentity>,
    pub provider_kind: talos_types::AgentProviderKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_agent_id: Option<String>,
    pub identity: AgentTurnRef,
    pub input: AgentMessage,
}

/// Parameters for interrupting one exact live invocation.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AgentInterruptParams {
    pub provider_kind: talos_types::AgentProviderKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_agent_id: Option<String>,
    pub identity: AgentTurnRef,
}

/// Harness admission facts the execution runtime commits before releasing their effects.
pub struct AgentAdmission {
    pub events: Vec<AgentEvent>,
    pub permit: AgentAdmissionPermit,
}

/// One paused execution returned immediately after Harness admission.
pub struct AgentRunExecution {
    pub admission: AgentAdmission,
    pub events: AgentProgressEventReceiver,
    pub settlement: AgentRunSettlementReceiver,
}

/// Opaque one-shot capability released after admission facts become durable.
pub struct AgentAdmissionPermit {
    action: Option<AgentPermitFuture>,
}

impl AgentAdmissionPermit {
    /// Create a paused effect capability owned by AgentHarness.
    pub fn new(action: impl Future<Output = AgentResult<()>> + Send + 'static) -> Self {
        Self {
            action: Some(Box::pin(action)),
        }
    }

    /// Consume the capability exactly once after admission is durable.
    pub async fn consume(mut self) -> AgentResult<()> {
        self.action
            .take()
            .expect("Agent admission permit is consumed by value")
            .await
    }
}

impl std::fmt::Debug for AgentAdmissionPermit {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("AgentAdmissionPermit")
    }
}

/// Ordered Provider progress events; waiting and terminal facts are excluded.
pub struct AgentProgressEventReceiver {
    receiver: mpsc::Receiver<AgentEvent>,
}

impl AgentProgressEventReceiver {
    /// Receive a bounded batch of already available progress without delaying live events.
    pub async fn recv_many(&mut self, events: &mut Vec<AgentEvent>, limit: usize) -> usize {
        self.receiver.recv_many(events, limit).await
    }

    /// Wrap the Harness-owned progress channel for the execution commit path.
    pub fn new(receiver: mpsc::Receiver<AgentEvent>) -> Self {
        Self { receiver }
    }

    /// Receive the next canonical progress fact.
    pub async fn recv(&mut self) -> Option<AgentEvent> {
        self.receiver.recv().await
    }
}

impl std::fmt::Debug for AgentProgressEventReceiver {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("AgentProgressEventReceiver")
    }
}

/// Unique waiting or terminal delivery of canonical Agent facts and invocation outcome.
/// The execution runtime publishes live and replayed committed results. Product consumers
/// project these facts without owning checkpoints or invoking a Provider.
/// Metrics are cumulative for the logical Turn, including earlier invocations.
#[derive(Debug, Clone)]
pub enum AgentRunSettlement {
    WaitingForInput {
        event: AgentEvent,
        metrics: AgentRunMetrics,
    },
    Finished {
        event: AgentEvent,
        metrics: AgentRunMetrics,
        /// Original live outcome; never reconstruct diagnostics from the event.
        result: talos_error::TalosResult<()>,
    },
}

/// One-shot settlement receiver paired with one `AgentRunExecution`.
pub struct AgentRunSettlementReceiver {
    receiver: oneshot::Receiver<AgentResult<AgentRunSettlement>>,
}

impl AgentRunSettlementReceiver {
    /// Wrap the Harness-owned settlement channel for the execution commit path.
    pub fn new(receiver: oneshot::Receiver<AgentResult<AgentRunSettlement>>) -> Self {
        Self { receiver }
    }

    /// Await the unique invocation settlement.
    pub async fn recv(self) -> AgentResult<AgentRunSettlement> {
        self.receiver.await.map_err(|_| {
            TalosError::new(
                talos_error::ErrorCode::InternalError,
                "Agent Harness stopped before delivering settlement",
            )
        })?
    }
}

impl std::fmt::Debug for AgentRunSettlementReceiver {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("AgentRunSettlementReceiver")
    }
}

#[cfg(test)]
#[path = "run_tests.rs"]
mod tests;

/// Stable product command identity; never includes Store leases or SQL state.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AgentCommandIdentity {
    pub command: talos_types::IdempotentCommand,
    pub idempotency_key: String,
    pub request_id: String,
    #[serde(default)]
    pub request_hash: String,
}

/// Local typed transport evidence: a Commit was sent but its admission result was lost.
/// Callers retain the original command identity and reconcile execution facts before retry.
#[derive(Debug)]
pub struct AgentAdmissionUnconfirmed(TalosError);
impl AgentAdmissionUnconfirmed {
    pub fn wrap(error: TalosError) -> TalosError {
        TalosError::new(error.error_code(), error.to_api_error().message.clone())
            .with_source(Self(error))
    }
    pub fn contains(error: &TalosError) -> bool {
        let mut source = std::error::Error::source(error);
        while let Some(current) = source {
            if current.is::<Self>() {
                return true;
            }
            source = current.source();
        }
        false
    }
}
impl std::fmt::Display for AgentAdmissionUnconfirmed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Execution admission confirmation was lost after Commit.")
    }
}
impl std::error::Error for AgentAdmissionUnconfirmed {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}
