pub use crate::generated_pb_codecs::{
    decode_agent_command_identity as decode_command, decode_interrupt_params,
    decode_interrupt_result as decode_interrupt_outcome,
    encode_agent_command_identity_infallible as encode_command,
    encode_interrupt_params_infallible as encode_interrupt_params,
    encode_interrupt_result_infallible as encode_interrupt_outcome,
};

use crate::AgentRunIntent;
use agent_pb as pb;
use pb::run_params::Admission;
use talos_config::Config;
use talos_error::TalosResult;

use super::context::{decode_context, encode_context};
use super::invalid;
use super::{decode_event, encode_event};
use super::{decode_message, encode_message};
use crate::error_pb;
use crate::{AgentInputParams, AgentInterruptParams, AgentRunParams};

pub fn encode_run_params(value: AgentRunParams) -> TalosResult<pb::RunParams> {
    if value.session_input.is_some() {
        return Err(invalid());
    }
    value.validate()?;
    Ok(pb::RunParams {
        subagent_limit: value.subagent_limit.map(std::num::NonZeroU32::get),
        command: value.command.map(encode_command),
        automation_origin: value
            .automation_origin
            .map(crate::automation_pb::encode_origin),
        context: Some(encode_context(value.context)?),
        input: Some(encode_message(value.input)?),
        admission: Some(match value.intent {
            AgentRunIntent::Start => Admission::Intent(pb::AgentRunIntent::Start as i32),
            AgentRunIntent::RespondUserAction => {
                Admission::Intent(pb::AgentRunIntent::RespondUserAction as i32)
            }
            AgentRunIntent::Retry {
                retry_of_message_id,
            } => Admission::RetryOfMessageId(retry_of_message_id),
        }),
    })
}

pub fn decode_run_params(value: pb::RunParams, config: &Config) -> TalosResult<AgentRunParams> {
    let value = AgentRunParams {
        session_input: None,
        subagent_limit: value
            .subagent_limit
            .map(|value| std::num::NonZeroU32::new(value).ok_or_else(invalid))
            .transpose()?,
        command: value.command.map(decode_command).transpose()?,
        automation_origin: value
            .automation_origin
            .map(crate::automation_pb::decode_origin)
            .transpose()?,
        context: decode_context(value.context, config)?,
        input: decode_message(value.input.ok_or_else(invalid)?)?,
        intent: match value.admission.ok_or_else(invalid)? {
            Admission::Intent(intent) => match pb::AgentRunIntent::try_from(intent) {
                Ok(pb::AgentRunIntent::Start) => AgentRunIntent::Start,
                Ok(pb::AgentRunIntent::RespondUserAction) => AgentRunIntent::RespondUserAction,
                _ => return Err(invalid()),
            },
            Admission::RetryOfMessageId(retry_of_message_id) => AgentRunIntent::Retry {
                retry_of_message_id,
            },
        },
    };
    value.validate()?;
    Ok(value)
}

// Session provenance is created exclusively at the owning Worker.
pub fn encode_input_params(value: AgentInputParams) -> TalosResult<pb::InputParams> {
    if value.session_input.is_some() {
        return Err(invalid());
    }
    Ok(pb::InputParams {
        agent_id: value.agent_id,
        identity: Some(super::encode_turn_ref(value.identity)),
        input: Some(encode_message(value.input)?),
        command: value.command.map(encode_command),
    })
}

pub fn decode_input_params(value: pb::InputParams) -> TalosResult<AgentInputParams> {
    if value.agent_id.is_empty() {
        return Err(invalid());
    }
    Ok(AgentInputParams {
        session_input: None,
        agent_id: value.agent_id,
        identity: super::decode_turn_ref(value.identity)?,
        input: decode_message(value.input.ok_or_else(invalid)?)?,
        command: value.command.map(decode_command).transpose()?,
    })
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
