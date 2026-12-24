use serde::{Deserialize, Serialize};
use talos_agent_api::{AgentEvent, AgentRunMetrics, AgentTurnRef};

use crate::AgentSessionContext;

/// Exclusive position in one execution runtime's durable Session generation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentSessionEventCursor {
    pub session_id: String,
    pub generation: u64,
    pub offset: i64,
}

/// Durable settlement facts needed to recover a missed live delivery.
/// Original in-process errors remain on the live settlement; replay uses the
/// canonical terminal event and never reconstructs diagnostics from JSON.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub enum AgentExecutionSettlement {
    WaitingForInput {
        metrics: AgentRunMetrics,
    },
    Finished {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        missing_registration: Option<talos_types::AutomationMode>,
        memory_usage: Vec<AgentMemoryModelUsage>,
        metrics: AgentRunMetrics,
    },
}

/// Durable operation kind selected by the original execution admission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentExecutionPurpose {
    Turn,
    Compaction,
}

/// One committed execution fact, independent of product Timeline notices.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentCommittedEvent {
    pub execution_purpose: AgentExecutionPurpose,
    pub history_supplement: Option<talos_agent_api::trajectory::SessionHistorySupplement>,
    pub execution_model: Option<talos_types::ModelRef>,
    pub cursor: AgentSessionEventCursor,
    pub event: AgentEvent,
    pub settlement: Option<AgentExecutionSettlement>,
    pub automation_input: Option<talos_types::AutomationInputOrigin>,
    pub command: Option<crate::AgentCommandIdentity>,
}

/// Authorized, bounded replay of a single Session's execution facts.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentSessionEventsParams {
    pub session: AgentSessionContext,
    pub after_cursor: Option<AgentSessionEventCursor>,
    pub limit: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentSessionEventsResult {
    pub events: Vec<AgentCommittedEvent>,
    pub next_cursor: AgentSessionEventCursor,
    pub has_more: bool,
    pub active_turn: Option<AgentTurnRef>,
}

impl AgentSessionEventsResult {
    /// Validate the entire page before consuming even a prefix of its facts.
    pub fn validate(
        &self,
        session_id: &str,
        after_cursor: Option<&AgentSessionEventCursor>,
    ) -> talos_error::TalosResult<()> {
        use talos_agent_api::AgentEventPayload;
        use talos_error::{ErrorCode, TalosError};
        let conflict = |message: &'static str| TalosError::new(ErrorCode::Conflict, message);
        let last = &self.next_cursor;
        if last.session_id != session_id
            || last.offset < 0
            || self.events.len() > MAX_EXECUTION_PAGE_EVENTS
        {
            return Err(conflict(
                "Execution event page has an invalid source position",
            ));
        }
        let mut offset = if let Some(after) = after_cursor {
            if after.session_id != session_id
                || after.generation != last.generation
                || after.offset < 0
            {
                return Err(conflict(
                    "Execution event page has a mismatched starting cursor",
                ));
            }
            after.offset
        } else {
            0
        };
        let mut bytes = 0usize;
        for fact in &self.events {
            let size = serde_json::to_vec(fact)
                .map_err(|err| TalosError::internal_with_source("Measure execution event.", err))?
                .len();
            bytes = bytes.saturating_add(size);
            if size > MAX_EXECUTION_EVENT_BYTES
                || bytes > MAX_EXECUTION_PAGE_BYTES
                || fact.cursor.session_id != session_id
                || fact.event.identity.session_id != session_id
                || fact.cursor.generation != last.generation
                || fact.cursor.offset <= offset
                || fact.event.sequence == 0
            {
                return Err(conflict(
                    "Execution event page is oversized or not in source order",
                ));
            }
            if let Some(supplement) = &fact.history_supplement {
                if !fact.event.payload.is_terminal()
                    || supplement.identity != fact.event.identity
                    || !supplement.payloads.is_empty()
                {
                    return Err(conflict(
                        "Execution trajectory metadata must belong to its completed Turn",
                    ));
                }
            }
            match (&fact.event.payload, &fact.settlement) {
                (
                    AgentEventPayload::WaitingForInput(_),
                    Some(AgentExecutionSettlement::WaitingForInput { .. }),
                ) => {}
                (
                    AgentEventPayload::TurnCompleted(_) | AgentEventPayload::TurnFailed(_),
                    Some(AgentExecutionSettlement::Finished { .. }),
                ) => {}
                (
                    AgentEventPayload::WaitingForInput(_)
                    | AgentEventPayload::TurnCompleted(_)
                    | AgentEventPayload::TurnFailed(_),
                    _,
                ) => {
                    return Err(conflict(
                        "Execution settlement metadata is missing or inconsistent",
                    ))
                }
                (_, Some(_)) => {
                    return Err(conflict("Execution progress cannot carry a settlement"))
                }
                (_, None) => {}
            }
            offset = fact.cursor.offset;
        }
        if offset != last.offset || (self.events.is_empty() && self.has_more) {
            return Err(conflict("Execution page cursor skips facts"));
        }
        Ok(())
    }
}

pub const MAX_EXECUTION_CAPTURE_BYTES: usize = 1024 * 1024;
pub const MAX_EXECUTION_PAGE_BYTES: usize = 2 * 1024 * 1024;
// Reserve the page envelope so every admitted event can advance its replay cursor.
pub const MAX_EXECUTION_EVENT_BYTES: usize = MAX_EXECUTION_PAGE_BYTES - 1024;
pub const MAX_EXECUTION_PAGE_EVENTS: usize = 256;

/// Complete typed input accepted by the execution owner, including the chosen
/// configuration and causal version. Used for durable idempotency comparison.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub enum AgentExecutionCommand {
    Run {
        params: Box<crate::AgentRunParams>,
    },
    Input {
        params: Box<crate::AgentInputParams>,
    },
    Compaction {
        context: Box<crate::AgentContext>,
    },
}

/// Local auxiliary model usage, retained with its owning execution result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentMemoryModelUsage {
    pub request_id: String,
    pub model_ref: talos_types::ModelRef,
    pub usage: talos_types::TokenUsage,
    pub completed_at: i64,
    pub timezone: String,
}

/// Read one sealed execution trajectory body in bounded UTF-8 chunks.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentExecutionPayloadParams {
    pub session: AgentSessionContext,
    pub identity: AgentTurnRef,
    pub payload_id: String,
    pub offset: u64,
    pub limit: usize,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentExecutionPayloadResult {
    pub data: String,
    pub next_offset: Option<u64>,
}
