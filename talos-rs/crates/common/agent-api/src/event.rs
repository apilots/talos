use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use talos_types::{PendingUserAction, TokenUsage};
use ts_rs::TS;

use crate::{AgentMessage, AgentMessageBlock, AgentToolProgress, AgentTurnRef};

/// Canonical append-only fact emitted during one logical Agent Turn.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentEvent {
    pub identity: AgentTurnRef,
    #[ts(type = "number")]
    pub sequence: u64,
    #[ts(type = "number")]
    pub occurred_at: i64,
    pub payload: AgentEventPayload,
}

/// Persisted product event exposed by Timeline, history, protocols, and SDKs.
///
/// Service is the only layer allowed to combine Store persistence metadata
/// with the canonical `AgentEvent`. Transport layers may frame this value but
/// must not duplicate its Agent identity, sequence, or timestamp fields.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TimelineEvent {
    pub event_id: String,
    #[ts(type = "number")]
    pub event_seq: i64,
    #[ts(type = "number")]
    pub persisted_at: i64,
    pub event: TimelineEventPayload,
}

/// Timeline combines execution facts and product notices in one durable cursor.
/// Notices never enter the Agent reducer or consume an execution sequence number.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(tag = "type", content = "data", rename_all = "camelCase")]
pub enum TimelineEventPayload {
    Agent(AgentEvent),
    SystemNotice(TimelineSystemNotice),
}

/// A product-owned notice attached to a Turn, independent of its execution lifecycle.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TimelineSystemNotice {
    pub identity: AgentTurnRef,
    #[ts(type = "number")]
    pub occurred_at: i64,
    pub notice: crate::AgentSystemNotice,
}

impl TimelineSystemNotice {
    /// Construct the typed public terminal outcome notice for one Primary Turn.
    pub fn primary_outcome(
        identity: AgentTurnRef,
        occurred_at: i64,
        outcome: crate::PrimaryTurnOutcomeNotice,
    ) -> Self {
        let level = match outcome.kind {
            crate::PrimaryTurnOutcomeKind::Failed => talos_types::TalosTimelineNoticeLevel::Error,
            crate::PrimaryTurnOutcomeKind::Stopped => {
                talos_types::TalosTimelineNoticeLevel::Warning
            }
            crate::PrimaryTurnOutcomeKind::Reply
            | crate::PrimaryTurnOutcomeKind::Handoff
            | crate::PrimaryTurnOutcomeKind::Activity => {
                talos_types::TalosTimelineNoticeLevel::Info
            }
        };
        Self {
            identity,
            occurred_at,
            notice: crate::AgentSystemNotice {
                level,
                content: crate::SystemNoticeContent::PrimaryOutcome(outcome),
            },
        }
    }

    pub fn primary_outcome_notice(&self) -> Option<&crate::PrimaryTurnOutcomeNotice> {
        match &self.notice.content {
            crate::SystemNoticeContent::PrimaryOutcome(outcome) => Some(outcome),
            _ => None,
        }
    }

    /// Whether this product notice terminates its Turn in the public Timeline.
    pub fn is_terminal(&self) -> bool {
        self.primary_outcome_notice().is_some()
    }
}

impl TimelineEventPayload {
    /// Identity used for Session authorization and Turn filtering across all facts.
    pub fn identity(&self) -> &AgentTurnRef {
        match self {
            Self::Agent(event) => &event.identity,
            Self::SystemNotice(notice) => &notice.identity,
        }
    }

    /// Execution-only consumers must explicitly exclude product notices.
    pub fn agent_event(&self) -> Option<&AgentEvent> {
        match self {
            Self::Agent(event) => Some(event),
            Self::SystemNotice(_) => None,
        }
    }

    /// Whether this Timeline event ends its Turn (execution terminal or public Primary outcome).
    pub fn is_terminal(&self) -> bool {
        match self {
            Self::Agent(event) => event.payload.is_terminal(),
            Self::SystemNotice(notice) => notice.is_terminal(),
        }
    }
}

/// Current nonterminal Turn projection for one Session.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TimelineActiveTurn {
    /// Exact admitted automation Input; later User Steer messages remain ordinary.
    #[serde(default)]
    pub automation_input: Option<talos_types::AutomationInputOrigin>,
    pub identity: AgentTurnRef,
    pub initial_message_id: Option<String>,
    /// Observed execution state, derived only from committed execution runtime facts.
    pub state: crate::ActiveTurnState,
    /// Product management has requested cancellation; this is not an execution fact.
    pub cancellation_requested: bool,
    pub last_event_id: String,
    #[ts(type = "number")]
    pub updated_at: i64,
}

/// One running Turn read at the exact durable offset in `lastEventId`.
///
/// Restore messages and sequence together, then subscribe strictly after that
/// offset. This read does not replace raw event replay or completed history.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActiveTurnSnapshot {
    /// Admitted inputs outside model-visible history, ordered by admission.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pending_steering: Option<Vec<crate::AgentMessage>>,
    #[serde(flatten)]
    pub active_turn: TimelineActiveTurn,
    #[ts(type = "number")]
    pub last_sequence: u64,
    #[ts(type = "number")]
    pub last_event_seq: i64,
    pub messages: Vec<crate::AgentMessage>,
    pub metrics: AgentRunMetrics,
    pub pending_input: Option<AgentPendingInput>,
    pub notices: Vec<TimelineEvent>,
}

/// Interpretation of the cursor used for one Timeline replay.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum TimelineCursorStatus {
    Current,
    FromBeginning,
}

/// Stable bounded replay of committed Agent events.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TimelineReplay {
    pub events: Vec<TimelineEvent>,
    pub high_water_mark_event_id: Option<String>,
    pub next_cursor: Option<String>,
    #[ts(type = "number")]
    pub last_event_seq: i64,
    pub cursor_status: TimelineCursorStatus,
}

/// Canonical Timeline recovery result shared by every transport.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecoverTimelineResponse {
    pub replay: TimelineReplay,
    pub active_turn: Option<TimelineActiveTurn>,
}

/// Canonical response for querying the current nonterminal Turn of a Session.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionActiveTurnResponse {
    /// Durable Session history generation; changes only when history is reset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub history_generation: Option<u64>,
    pub active_turn: Option<ActiveTurnSnapshot>,
    /// Latest terminal Turn covered by the captured running offset (or idle tail).
    /// Parallel History reads must cover this position before restoring the Turn.
    #[ts(type = "number")]
    pub last_completed_event_seq: i64,
    /// Latest durable Session event, including terminal facts and product notices.
    /// Metadata observation only; ordered events update connected clients incrementally.
    /// This is not a history replay boundary.
    pub latest_event_id: Option<String>,
}

/// Lightweight Session activity invalidation; full Turn content is read on demand.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionActiveTurnStatus {
    pub active_turn: Option<TimelineActiveTurn>,
    pub latest_event_id: Option<String>,
}

/// Live invalidation of the existing active Turn projection, without an Agent
/// event or execution claim. Subscribers recover through the original API.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionActiveTurnChangedNotification {
    pub session_id: String,
    pub state: SessionActiveTurnStatus,
}

/// Closed union of canonical Agent Turn lifecycle events.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(tag = "type", content = "data", rename_all = "camelCase")]
pub enum AgentEventPayload {
    /// Admission only. The user message enters the checkpoint at dispatch.
    SteeringSubmitted(AgentMessage),
    TurnStarted(AgentTurnStarted),
    MessageStarted(AgentMessageStarted),
    MessageBlockStarted(AgentMessageBlockStarted),
    MessageBlockDelta(AgentMessageBlockDelta),
    MessageBlockCompleted(AgentMessageBlockCompleted),
    MessageCompleted(AgentMessage),
    /// Authoritative replacement of all blocks in an open Provider message, including an empty list.
    MessageSnapshot(AgentMessage),
    /// A live interaction while other tools still run. No invocation settlement.
    UserActionRequested(AgentPendingInput),
    WaitingForInput(AgentPendingInput),
    MetricsUpdated(AgentRunMetrics),
    TurnCompleted(AgentTurnCompleted),
    TurnFailed(AgentTurnFailed),
}

impl AgentEventPayload {
    /// Whether this canonical fact ends its Turn, independently of presentation.
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::TurnCompleted(_) | Self::TurnFailed(_))
    }
}

/// Marker payload for the unique start of one logical Turn.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
pub struct AgentTurnStarted {}

/// Started snapshot of one canonical Agent message.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentMessageStarted {
    pub message: AgentMessage,
}

/// Started snapshot of one block inside an existing message.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentMessageBlockStarted {
    pub message_id: String,
    pub block: AgentMessageBlock,
}

/// Incremental typed update for one running message block.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentMessageBlockDelta {
    pub message_id: String,
    pub block_id: String,
    pub delta: AgentMessageBlockDeltaContent,
}

/// Closed union of incremental block updates accepted by the reducer.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(tag = "type", content = "data", rename_all = "camelCase")]
pub enum AgentMessageBlockDeltaContent {
    Text(String),
    AssistantTextPhase(crate::AgentAssistantTextPhase),
    ToolCallArguments(AgentToolCallArgumentsDelta),
    ToolProgress(AgentToolProgress),
    ContextCompaction(AgentContextCompactionDelta),
}

/// Incremental JSON fragment for one Tool call argument object.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentToolCallArgumentsDelta {
    pub json_fragment: String,
}

/// Incremental typed update for a context-compaction block.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentContextCompactionDelta {
    pub stage: Option<talos_types::ContextCompactionStage>,
    pub outcome: Option<talos_types::ContextCompactionOutcome>,
    pub metrics: Option<talos_types::ContextCompactionMetrics>,
    pub message: Option<String>,
}

/// Completed snapshot of one block inside an existing message.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentMessageBlockCompleted {
    pub message_id: String,
    pub block: AgentMessageBlock,
}

/// Typed input required before the logical Turn can continue.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum AgentPendingInput {
    Message {
        #[schemars(rename = "actionId")]
        action_id: String,
        prompt: String,
    },
    UserAction {
        action: PendingUserAction,
    },
}

impl AgentPendingInput {
    /// Return the canonical action identity used by durable waiting admission.
    pub fn action_id(&self) -> &str {
        match self {
            Self::Message { action_id, .. } => action_id,
            Self::UserAction { action } => &action.action_id,
        }
    }
}

/// Aggregated execution metrics that do not duplicate terminal outcome.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentRunMetrics {
    pub model_rounds: u32,
    pub tool_calls: u32,
    pub tool_successes: u32,
    pub tool_errors: u32,
    pub usage: TokenUsage,
    /// Last measured model context window after this invocation.
    pub context: Option<talos_types::ContextUsage>,
    #[ts(type = "number | null")]
    pub duration_ms: Option<u64>,
}

/// Successful terminal metadata for one logical Turn.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentTurnCompleted {
    pub stop_reason: AgentStopReason,
}

/// Provider-neutral successful stop reason.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum AgentStopReason {
    EndTurn,
    OutputLimit,
    TransferUnresolved,
}

/// Failed terminal metadata for one logical Turn.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentTurnFailed {
    pub error: talos_error::ApiError,
    /// Runtime-owned retry policy; not part of the reusable public error object.
    pub retryable: bool,
}

#[cfg(test)]
#[path = "event_tests.rs"]
mod tests;

/// One ordered subscription combines durable events and live invalidations.
#[derive(Debug, Clone)]
pub enum TimelineSubscriptionMessage {
    ActiveTurnChanged(Box<SessionActiveTurnChangedNotification>),
    Event(Box<TimelineEvent>),
    MessageQueueChanged(talos_types::MessageQueueChangedNotification),
    AutomationChanged(talos_types::AutomationChangedNotification),
    Closed(Box<talos_types::SubscriptionTerminatedEvent>),
}
