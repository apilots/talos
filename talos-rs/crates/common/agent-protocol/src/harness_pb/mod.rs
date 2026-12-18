//! Typed projections between the canonical Harness contract and protobuf.

pub(crate) mod context;
pub(crate) mod run;

#[cfg(test)]
mod tests;

pub use context::{
    decode_context, decode_metrics, decode_model, decode_model_selection, decode_queue_context,
    decode_session_context, decode_turn_ref, encode_context, encode_metrics, encode_model,
    encode_model_selection, encode_session_context, encode_turn_ref,
};
pub use run::{
    decode_admission_events, decode_command, decode_input_params, decode_interrupt_outcome,
    decode_interrupt_params, decode_run_params, decode_settlement, encode_admission_events,
    encode_command, encode_input_params, encode_interrupt_outcome, encode_interrupt_params,
    encode_run_params, encode_settlement,
};

use talos_error::{ErrorCode, TalosError};

pub(crate) fn invalid() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "Agent Harness RPC payload is invalid",
    )
}
pub use crate::generated_pb_codecs::{
    decode_agent_event as decode_event, decode_agent_message as decode_message,
    decode_collaboration_result as decode_collaboration, decode_compaction,
    decode_compaction_delta, decode_git_placement_notice as decode_git_placement,
    decode_message_block as decode_block, decode_pending_input, decode_system_notice,
    decode_tool_content, decode_tool_progress, decode_user_content,
    encode_agent_event as encode_event, encode_agent_message as encode_message,
    encode_assistant_phase as encode_phase,
    encode_collaboration_result_infallible as encode_collaboration,
    encode_compaction_delta_infallible as encode_compaction_delta,
    encode_compaction_infallible as encode_compaction,
    encode_git_placement_notice_infallible as encode_git_placement,
    encode_message_block as encode_block, encode_pending_input_infallible as encode_pending_input,
    encode_system_notice_infallible as encode_system_notice, encode_tool_content,
    encode_tool_progress_infallible as encode_tool_progress,
    encode_user_content_infallible as encode_user_content,
};

pub fn decode_phase(
    value: i32,
) -> talos_error::TalosResult<talos_agent_api::AgentAssistantTextPhase> {
    crate::generated_pb_codecs::decode_assistant_phase(value, invalid)
}

pub(crate) fn encode_json(value: &serde_json::Value) -> talos_error::TalosResult<String> {
    serde_json::to_string(value).map_err(|_| invalid())
}

pub(crate) fn decode_json(value: &str) -> talos_error::TalosResult<serde_json::Value> {
    serde_json::from_str(value).map_err(|_| invalid())
}

pub(crate) fn encode_tool_arguments(
    value: talos_types::ToolArguments,
) -> talos_error::TalosResult<agent_pb::ToolArguments> {
    Ok(agent_pb::ToolArguments {
        json_utf8: encode_json(value.as_inner())?,
    })
}

pub(crate) fn decode_tool_arguments(
    value: agent_pb::ToolArguments,
) -> talos_error::TalosResult<talos_types::ToolArguments> {
    Ok(talos_types::ToolArguments::new(decode_json(
        &value.json_utf8,
    )?))
}

pub(crate) fn encode_json_content(
    value: talos_types::JsonContentValue,
) -> talos_error::TalosResult<agent_pb::JsonContent> {
    Ok(agent_pb::JsonContent {
        json_utf8: encode_json(value.as_inner())?,
    })
}

pub(crate) fn decode_json_content(
    value: agent_pb::JsonContent,
) -> talos_error::TalosResult<talos_types::JsonContentValue> {
    Ok(talos_types::JsonContentValue::new(decode_json(
        &value.json_utf8,
    )?))
}

pub(crate) fn encode_user_form_value(value: talos_types::UserFormValue) -> agent_pb::UserFormValue {
    use agent_pb::user_form_value::Value as Wire;
    let encoded = match value {
        talos_types::UserFormValue::Text(v) => Wire::Text(v),
        talos_types::UserFormValue::Single(v) => Wire::Single(v),
        talos_types::UserFormValue::Multi(values) => {
            Wire::Multi(agent_pb::UserFormMultiValue { values })
        }
        talos_types::UserFormValue::Boolean(v) => Wire::Boolean(v),
        talos_types::UserFormValue::Number(v) => Wire::Number(v.get()),
    };
    agent_pb::UserFormValue {
        value: Some(encoded),
    }
}

pub(crate) fn decode_user_form_value(
    value: agent_pb::UserFormValue,
) -> talos_error::TalosResult<talos_types::UserFormValue> {
    use agent_pb::user_form_value::Value as Wire;
    match value.value.ok_or_else(invalid)? {
        Wire::Text(v) => Ok(talos_types::UserFormValue::Text(v)),
        Wire::Single(v) => Ok(talos_types::UserFormValue::Single(v)),
        Wire::Multi(v) => Ok(talos_types::UserFormValue::Multi(v.values)),
        Wire::Boolean(v) => Ok(talos_types::UserFormValue::Boolean(v)),
        Wire::Number(v) => Ok(talos_types::UserFormValue::Number(
            talos_types::UserFormNumber::new(v)?,
        )),
    }
}
