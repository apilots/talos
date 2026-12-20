use talos_agent_api::{ActiveTurnState, AgentEvent, AgentEventPayload, AgentTurnRef};
use talos_error::{TalosError, TalosResult};
use talos_storage::{Row, StorageTransaction};

use super::{AgentActiveTurnRecord, AgentEventRecord};
use crate::sqlite_helpers::{
    decode_json, encode_json, sqlite_str_enum, StorageRowExt, StorageTxQueryExt,
};

pub(in crate::session) const VISIBLE_EVENT_COLUMNS: &str =
    "event_seq, session_id, turn_id, sequence, occurred_at, persisted_at, payload_json";

const ERR_EXECUTION_RECORD: &str =
    "Agent execution record is missing; technical details were withheld.";

sqlite_str_enum!(
    parse_turn_state,
    ActiveTurnState,
    "unknown Agent Turn state; technical details were withheld.",
    {
        "running" => ActiveTurnState::Running,
        "waiting_for_input" => ActiveTurnState::WaitingForInput,
        "cancelling" => ActiveTurnState::Cancelling,
    }
);

#[derive(Clone, Copy)]
pub(crate) struct PreservedEventPosition {
    pub(crate) event_seq: i64,
    pub(crate) persisted_at: i64,
}

/// Rebuilds keep the original product cursor and receipt position.
pub(crate) async fn write_event(
    transaction: &mut dyn StorageTransaction,
    event: &AgentEvent,
    position: Option<PreservedEventPosition>,
) -> TalosResult<AgentEventRecord> {
    let payload_json = match &event.payload {
        AgentEventPayload::MetricsUpdated(_)
        | AgentEventPayload::MessageBlockStarted(_)
        | AgentEventPayload::MessageBlockDelta(_)
        | AgentEventPayload::MessageBlockCompleted(_)
        | AgentEventPayload::MessageSnapshot(_) => "null".into(),
        AgentEventPayload::MessageStarted(_) => "null".into(),
        AgentEventPayload::MessageCompleted(message)
            if message.role != talos_agent_api::AgentMessageRole::User =>
        {
            "null".into()
        }
        AgentEventPayload::MessageCompleted(_) => {
            let mut admission = event.clone();
            super::super::worker_projection::discard_message_blocks(&mut admission);
            encode_json(&admission.payload, "Agent event")?
        }
        _ => encode_json(&event.payload, "Agent event")?,
    };
    let sequence = event.sequence.to_string();
    let occurred_at = event.occurred_at.to_string();
    let persisted_at_param = position
        .map_or_else(
            || chrono::Utc::now().timestamp(),
            |position| position.persisted_at,
        )
        .to_string();
    let sql = "INSERT INTO agent_events (
            event_seq, session_id, turn_id, sequence, occurred_at, persisted_at, payload_json,
            history_generation
        )
        VALUES (NULLIF(?1, ''), ?2, ?3, ?4, ?5, ?6, ?7,
                COALESCE((SELECT history_generation FROM sessions WHERE session_key = ?2), 0))
        RETURNING event_seq,persisted_at";
    let row = transaction
        .query_opt(
            sql,
            &[
                &position
                    .map(|position| position.event_seq.to_string())
                    .unwrap_or_default(),
                event.identity.session_id.as_str(),
                event.identity.turn_id.as_str(),
                sequence.as_str(),
                occurred_at.as_str(),
                persisted_at_param.as_str(),
                payload_json.as_str(),
            ],
        )
        .await?
        .ok_or_else(|| TalosError::internal("Agent event insert returned no record"))?;
    Ok(AgentEventRecord {
        event_seq: row.req_i64("event_seq", ERR_EXECUTION_RECORD)?,
        persisted_at: row.req_i64("persisted_at", ERR_EXECUTION_RECORD)?,
        event: event.clone(),
    })
}

pub(super) const ACTIVE_TURN_QUERY: &str = "
    SELECT active.session_id, active.turn_id, active.initial_message_id,
           active.state, active.cancellation_request_id, active.last_event_seq,
           (SELECT event.payload_json FROM visible_agent_events AS event
            WHERE event.event_seq = active.last_event_seq) AS active_payload_json,
           active.updated_at
    FROM agent_active_turns AS active
    WHERE active.session_id = ?";

pub(crate) async fn load_active_turn(
    transaction: &mut dyn StorageTransaction,
    session_id: &str,
) -> TalosResult<Option<AgentActiveTurnRecord>> {
    transaction
        .query_opt(ACTIVE_TURN_QUERY, &[session_id])
        .await?
        .as_ref()
        .map(parse_active_turn)
        .transpose()
}

pub(crate) fn parse_event_record(row: &Row) -> TalosResult<AgentEventRecord> {
    let payload = row.json_col("payload_json", "Agent event")?;
    Ok(AgentEventRecord {
        event_seq: row.req_i64("event_seq", ERR_EXECUTION_RECORD)?,
        persisted_at: row.req_i64("persisted_at", ERR_EXECUTION_RECORD)?,
        event: AgentEvent {
            identity: AgentTurnRef::new(
                row.req_str("session_id", ERR_EXECUTION_RECORD)?,
                row.req_str("turn_id", ERR_EXECUTION_RECORD)?,
            ),
            sequence: row.req_u64("sequence", ERR_EXECUTION_RECORD)?,
            occurred_at: row.req_i64("occurred_at", ERR_EXECUTION_RECORD)?,
            payload,
        },
    })
}

pub(crate) fn parse_active_turn_state(row: &Row) -> TalosResult<ActiveTurnState> {
    parse_turn_state(&row.req_str("state", ERR_EXECUTION_RECORD)?)
}

pub(crate) fn parse_active_turn(row: &Row) -> TalosResult<AgentActiveTurnRecord> {
    let state = parse_active_turn_state(row)?;
    Ok(AgentActiveTurnRecord {
        identity: AgentTurnRef::new(
            row.req_str("session_id", ERR_EXECUTION_RECORD)?,
            row.req_str("turn_id", ERR_EXECUTION_RECORD)?,
        ),
        initial_message_id: row.opt_non_empty("initial_message_id"),
        state,
        cancellation_requested: row.get_string("cancellation_request_id").is_some(),
        last_event_seq: row.req_i64("last_event_seq", ERR_EXECUTION_RECORD)?,
        current_action_id: if state == ActiveTurnState::WaitingForInput {
            let raw = row.get_string("active_payload_json").ok_or_else(|| {
                TalosError::internal("Waiting product projection has no committed event")
            })?;
            match decode_json::<AgentEventPayload>(&raw, "waiting product event")? {
                AgentEventPayload::WaitingForInput(input) => Some(input.action_id().to_owned()),
                _ => {
                    return Err(TalosError::internal(
                        "Waiting product projection has no waiting event",
                    ))
                }
            }
        } else {
            None
        },
        updated_at: row.req_i64("updated_at", ERR_EXECUTION_RECORD)?,
    })
}
