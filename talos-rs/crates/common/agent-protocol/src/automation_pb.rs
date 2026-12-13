//! Closed Goal/Loop codecs for both local and reverse resource RPC.
pub use crate::generated_pb_codecs::{
    decode_automation_control_result as decode_result,
    decode_automation_input_origin as decode_input_origin,
    encode_automation_control_result_infallible as encode_result,
};

use agent_pb as pb;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{
    AutomationControlResult, AutomationInputOrigin, AutomationModelRequest, AutomationObjectRef,
};

#[path = "automation_pb/actions.rs"]
pub(crate) mod actions;
#[path = "automation_pb/facts.rs"]
pub(crate) mod facts;
pub use crate::generated_pb_codecs::{
    decode_automation_turn_origin as decode_origin,
    encode_automation_model_params as encode_model_params,
    encode_automation_turn_origin_infallible as encode_origin,
};

pub fn decode_model_params(
    value: Option<pb::AutomationModelParams>,
) -> TalosResult<AutomationModelRequest> {
    crate::generated_pb_codecs::decode_automation_model_params(value.ok_or_else(invalid)?)
        .map_err(|_| invalid())
}

/// Validate transport identity only; authorization and business state belong to Service.
pub(crate) fn validate_identity(value: &AutomationModelRequest) -> TalosResult<()> {
    let caller = &value.caller;
    for value in [
        &caller.session_id,
        &caller.turn_id,
        &caller.agent_id,
        &value.call_id,
    ] {
        required(value)?;
    }
    Ok(())
}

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

pub fn encode_response(
    value: TalosResult<AutomationControlResult>,
) -> pb::ExecuteAutomationResponse {
    use pb::execute_automation_response::Result;
    pb::ExecuteAutomationResponse {
        result: Some(match value {
            Ok(value) => Result::Accepted(Box::new(encode_result(value))),
            Err(error) => Result::Failure(Box::new(crate::error_pb::encode_failure(&error))),
        }),
    }
}

pub fn decode_response(
    value: pb::ExecuteAutomationResponse,
) -> TalosResult<AutomationControlResult> {
    match value.result.ok_or_else(invalid)? {
        pb::execute_automation_response::Result::Accepted(value) => decode_result(*value),
        pb::execute_automation_response::Result::Failure(value) => {
            Err(crate::error_pb::decode_failure(*value)?)
        }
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
