pub use crate::generated_pb_codecs::{
    decode_agent_command_identity as decode_command, decode_input_params, decode_interrupt_params,
    decode_interrupt_result as decode_interrupt_outcome,
    encode_agent_command_identity_infallible as encode_command, encode_input_params,
    encode_interrupt_params_infallible as encode_interrupt_params,
    encode_interrupt_result_infallible as encode_interrupt_outcome,
};

use agent_pb as pb;
use talos_config::Config;
use talos_error::TalosResult;

use super::context::{decode_context, encode_context};
use super::invalid;
use super::{decode_event, encode_event};
use super::{decode_message, encode_message};
use crate::error_pb;
use crate::{AgentInputParams, AgentInterruptParams, AgentRunParams};

pub fn encode_run_params(value: AgentRunParams) -> TalosResult<pb::RunParams> {
    value.validate()?;
    Ok(pb::RunParams {
        subagent_limit: value.subagent_limit.map(std::num::NonZeroU32::get),
        command: value.command.map(encode_command),
        automation_origin: value
            .automation_origin
            .map(crate::automation_pb::encode_origin),
        delivery_input: value.delivery_input,
        context: Some(encode_context(value.context)?),
        input: Some(encode_message(value.input)?),
        intent: crate::generated_pb_codecs::encode_agent_run_intent(value.intent),
    })
}

pub fn decode_run_params(value: pb::RunParams, config: &Config) -> TalosResult<AgentRunParams> {
    let value = AgentRunParams {
        subagent_limit: value
            .subagent_limit
            .map(|value| std::num::NonZeroU32::new(value).ok_or_else(invalid))
            .transpose()?,
        command: value.command.map(decode_command).transpose()?,
        automation_origin: value
            .automation_origin
            .map(crate::automation_pb::decode_origin)
            .transpose()?,
        delivery_input: value.delivery_input,
        context: decode_context(value.context, config)?,
        input: decode_message(value.input.ok_or_else(invalid)?)?,
        intent: crate::generated_pb_codecs::decode_agent_run_intent(value.intent, invalid)?,
    };
    value.validate()?;
    Ok(value)
}

pub(crate) fn validate_input_params(value: &AgentInputParams) -> TalosResult<()> {
    if value.agent_id.is_empty() {
        return Err(invalid());
    }
    Ok(())
}

pub(crate) fn validate_interrupt_params(value: &AgentInterruptParams) -> TalosResult<()> {
    if value.agent_id.is_empty() {
        return Err(invalid());
    }
    Ok(())
}

pub fn encode_admission_events(
    events: Vec<talos_agent_api::AgentEvent>,
) -> TalosResult<pb::Admission> {
    Ok(pb::Admission {
        events: events
            .into_iter()
            .map(encode_event)
            .collect::<TalosResult<_>>()?,
    })
}

pub fn decode_admission_events(
    value: pb::Admission,
) -> TalosResult<Vec<talos_agent_api::AgentEvent>> {
    value.events.into_iter().map(decode_event).collect()
}

pub use crate::generated_pb_codecs::{decode_settlement, encode_settlement};

pub(crate) fn encode_business_result(value: TalosResult<()>) -> pb::finished_settlement::Result {
    use pb::finished_settlement::Result;
    match value {
        Ok(()) => Result::Success(pb::Empty {}),
        Err(error) => Result::Failure(error_pb::encode_failure(&error)),
    }
}

pub(crate) fn decode_business_result(
    value: pb::finished_settlement::Result,
) -> TalosResult<TalosResult<()>> {
    use pb::finished_settlement::Result;
    Ok(match value {
        Result::Success(_) => Ok(()),
        Result::Failure(failure) => Err(error_pb::decode_failure(failure)?),
    })
}

pub(crate) fn validate_command(value: &crate::AgentCommandIdentity) -> TalosResult<()> {
    if value.idempotency_key.is_empty() || value.request_id.is_empty() {
        return Err(invalid());
    }
    Ok(())
}
