use talos_agent_api::{ActiveTurnState, AgentEvent, AgentTurnRef};
use talos_error::TalosResult;
use talos_storage::{Row, StorageTransaction};

use super::{AgentActiveTurnRecord, AgentEventRecord};
use crate::sqlite_helpers::{sqlite_str_enum, StorageRowExt, StorageTxQueryExt};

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

pub(super) const ACTIVE_TURN_QUERY: &str = "
    SELECT e.session_id,e.turn_id,
      (SELECT json_extract(i.payload_json,'$.data.messageId') FROM fixture_visible i
       WHERE i.session_id=e.session_id AND i.turn_id=e.turn_id AND i.sequence IS NOT NULL
         AND json_extract(i.payload_json,'$.type')='messageCompleted'
         AND json_extract(i.payload_json,'$.data.role')='user' ORDER BY i.event_seq LIMIT 1) AS initial_message_id,
      CASE WHEN json_extract(e.payload_json,'$.type')='waitingForInput'
           THEN 'waiting_for_input' ELSE 'running' END AS state,
      NULL AS cancellation_request_id,e.event_seq AS last_event_seq,
      COALESCE(json_extract(e.payload_json,'$.data.actionId'),
               json_extract(e.payload_json,'$.data.action.actionId')) AS current_action_id,
      e.persisted_at AS updated_at
    FROM fixture_visible e
    WHERE e.session_id=? AND e.sequence IS NOT NULL
      AND e.event_seq=(SELECT MAX(x.event_seq) FROM fixture_visible x
                       WHERE x.session_id=e.session_id AND x.sequence IS NOT NULL)
      AND json_extract(e.payload_json,'$.type') NOT IN ('turnCompleted','turnFailed')";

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
            Some(row.req_str("current_action_id", ERR_EXECUTION_RECORD)?)
        } else {
            None
        },
        updated_at: row.req_i64("updated_at", ERR_EXECUTION_RECORD)?,
    })
}
