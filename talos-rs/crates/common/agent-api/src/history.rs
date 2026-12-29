use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{AgentEventPayload, AgentRunFailure, AgentRunOutput, AgentRunResult, AgentTurnRef};
use talos_error::{TalosError, TalosResult};

/// One terminal Turn in canonical Session history.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionHistoryTurn {
    /// Admitted inputs outside model-visible history, ordered by admission.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pending_steering: Option<Vec<crate::AgentMessage>>,
    /// Session sends can start a Turn or arrive alongside ordinary inputs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub session_inputs: Option<Vec<talos_types::SessionHistoryInput>>,
    /// Exact admitted automation Input; later User Steer messages remain ordinary.
    #[serde(default)]
    pub automation_input: Option<talos_types::AutomationInputOrigin>,
    pub identity: AgentTurnRef,
    pub result: AgentRunResult,
    /// Pre-admission notices in Timeline order, including failed earlier submissions.
    pub preceding_notices: Vec<crate::TimelineEvent>,
    /// Product notices do not alter execution results or Provider continuation state.
    pub notices: Vec<crate::TimelineEvent>,
    #[ts(type = "number")]
    pub completed_event_seq: i64,
    #[ts(type = "number")]
    pub completed_at: i64,
}

impl SessionHistoryTurn {
    pub fn from_terminal(
        event: crate::AgentEvent,
        event_seq: i64,
        messages: Vec<crate::AgentMessage>,
        metrics: crate::AgentRunMetrics,
        automation_input: Option<talos_types::AutomationInputOrigin>,
    ) -> TalosResult<Self> {
        let result = match event.payload {
            AgentEventPayload::TurnCompleted(completion) => {
                AgentRunResult::Completed(AgentRunOutput {
                    messages,
                    metrics,
                    completion,
                })
            }
            AgentEventPayload::TurnFailed(failure) => AgentRunResult::Failed(AgentRunFailure {
                messages,
                metrics,
                failure,
            }),
            _ => {
                return Err(TalosError::internal(
                    "history terminal event is not terminal",
                ))
            }
        };
        Ok(Self {
            session_inputs: None,
            pending_steering: None,
            automation_input,
            identity: event.identity,
            result,
            preceding_notices: Vec::new(),
            notices: Vec::new(),
            completed_event_seq: event_seq,
            completed_at: event.occurred_at,
        })
    }

    /// Build one public Primary history Turn from safe direct-user messages and a typed outcome notice.
    pub fn from_primary_outcome(
        notice: crate::TimelineSystemNotice,
        event_seq: i64,
        mut messages: Vec<crate::AgentMessage>,
    ) -> TalosResult<Self> {
        let Some(outcome) = notice.primary_outcome_notice() else {
            return Err(TalosError::internal(
                "history terminal notice is not a Primary outcome",
            ));
        };
        if let Some(reply) =
            outcome.assistant_message(&notice.identity, event_seq, notice.occurred_at)
        {
            messages.push(reply);
        }
        let metrics = crate::AgentRunMetrics::default();
        let result = match outcome.kind {
            crate::PrimaryTurnOutcomeKind::Failed => {
                let error = outcome.error.clone().unwrap_or_else(|| {
                    TalosError::new(
                        talos_error::ErrorCode::InternalError,
                        outcome.public_text().unwrap_or("Primary Turn failed."),
                    )
                    .to_api_error()
                });
                AgentRunResult::Failed(AgentRunFailure {
                    messages,
                    metrics,
                    failure: crate::AgentTurnFailed {
                        error,
                        retryable: false,
                    },
                })
            }
            crate::PrimaryTurnOutcomeKind::Reply
            | crate::PrimaryTurnOutcomeKind::Handoff
            | crate::PrimaryTurnOutcomeKind::Activity
            | crate::PrimaryTurnOutcomeKind::Stopped => AgentRunResult::Completed(AgentRunOutput {
                messages,
                metrics,
                completion: crate::AgentTurnCompleted {
                    stop_reason: crate::AgentStopReason::EndTurn,
                },
            }),
        };
        Ok(Self {
            session_inputs: None,
            pending_steering: None,
            automation_input: None,
            identity: notice.identity,
            result,
            preceding_notices: Vec::new(),
            notices: Vec::new(),
            completed_event_seq: event_seq,
            completed_at: notice.occurred_at,
        })
    }
}

/// Bounded canonical Session history shared by every transport and SDK.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionHistoryResponse {
    /// Durable Session history generation; changes only when history is reset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub history_generation: Option<u64>,
    pub data: Vec<SessionHistoryTurn>,
    pub next_cursor: Option<String>,
    /// Newest completed Turn in this page, independent of sort order.
    /// Ascending consumers finish pagination before replay; descending consumers
    /// use the first page boundary and load older pages independently.
    /// This never advances past unfinished execution; null means no completed Turn.
    pub last_stable_event_id: Option<String>,
}
