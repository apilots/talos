//! Closed Goal/Loop codecs for bound Worker commands.
pub use crate::generated_pb_codecs::{
    decode_automation_control_result as decode_result,
    decode_automation_input_origin as decode_input_origin,
    encode_automation_control_result_infallible as encode_result,
};

use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{AutomationInputOrigin, AutomationObjectRef};

#[path = "automation_pb/actions.rs"]
pub(crate) mod actions;
#[path = "automation_pb/facts.rs"]
pub(crate) mod facts;
pub use crate::generated_pb_codecs::{
    decode_automation_turn_origin as decode_origin,
    encode_automation_turn_origin_infallible as encode_origin,
};

/// Shared exact Input metadata codec; identity validation remains closed and typed.
pub use crate::generated_pb_codecs::encode_automation_input_origin_infallible as encode_input_origin;
pub(crate) fn validate_input_origin(value: &AutomationInputOrigin) -> TalosResult<()> {
    required(&value.message_id)
}

pub(crate) fn validate_object_ref(value: &AutomationObjectRef) -> TalosResult<()> {
    match value {
        AutomationObjectRef::Goal { goal_id } => required(goal_id),
        AutomationObjectRef::Loop { loop_id } => required(loop_id),
    }
}

pub(crate) fn required(value: &str) -> TalosResult<()> {
    if value.trim().is_empty() {
        Err(invalid())
    } else {
        Ok(())
    }
}

pub(crate) fn invalid() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "Automation RPC payload is malformed",
    )
}
