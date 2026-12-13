//! Closed codecs for causal metadata; business messages retain their original definitions.
pub use crate::generated_pb_codecs::{
    decode_session_execution_state as decode_state,
    decode_session_history_cursor as decode_history_cursor,
    encode_session_execution_state_infallible as encode_state,
    encode_session_history_cursor_infallible as encode_history_cursor,
};

use crate::SessionHistoryCursor;
use agent_pb as pb;
use talos_error::{ErrorCode, TalosError, TalosResult};

pub(crate) fn cursor_invalid() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "Session history cursor is invalid",
    )
}

pub(crate) fn state_invalid() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "Session execution state has no history cursor",
    )
}

pub(crate) fn validate_history_cursor(history_cursor: &SessionHistoryCursor) -> TalosResult<()> {
    if history_cursor
        .completed_turn_id
        .as_ref()
        .is_some_and(|id| id.is_empty())
        || history_cursor.completed_turn_id.is_some()
            != (history_cursor.completed_event_sequence > 0)
    {
        return Err(cursor_invalid());
    }
    Ok(())
}

pub(crate) fn encode_active_turn(id: talos_types::AgentTurnRef) -> pb::TurnRef {
    pb::TurnRef {
        session_id: id.session_id,
        turn_id: id.turn_id,
    }
}

pub(crate) fn decode_active_turn(id: pb::TurnRef) -> talos_types::AgentTurnRef {
    talos_types::AgentTurnRef::new(id.session_id, id.turn_id)
}
