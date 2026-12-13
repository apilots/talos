//! Strict typed projection for Worker title execution.
use crate::{
    harness_pb, AgentSessionTitleOutcome, AgentSessionTitleParams, AgentSessionTitleResult,
};
use agent_pb as pb;
use talos_error::{ErrorCode, TalosError, TalosResult};
pub(crate) fn invalid() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "Session title execution data is invalid.",
    )
}
pub fn encode_params(value: AgentSessionTitleParams) -> pb::AgentSessionTitleParams {
    pb::AgentSessionTitleParams {
        mode: crate::generated_pb_codecs::encode_agent_session_title_mode(value.mode),
        session: Some(harness_pb::encode_session_context(value.session)),
        identity: Some(harness_pb::encode_turn_ref(value.identity)),
    }
}
pub fn decode_params(
    value: Option<pb::AgentSessionTitleParams>,
    config: &talos_config::Config,
) -> TalosResult<AgentSessionTitleParams> {
    let value = value.ok_or_else(invalid)?;
    let session = harness_pb::decode_session_context(value.session, config)?;
    let identity = harness_pb::decode_turn_ref(value.identity)?;
    if identity.session_id != session.session_id {
        return Err(invalid());
    }
    Ok(AgentSessionTitleParams {
        session,
        identity,
        mode: crate::generated_pb_codecs::decode_agent_session_title_mode(value.mode, invalid)?,
    })
}
pub use crate::generated_pb_codecs::{
    decode_agent_session_title_result as decode_result,
    encode_agent_session_title_result_infallible as encode_result,
};

pub(crate) fn validate_result(result: &AgentSessionTitleResult) -> TalosResult<()> {
    let AgentSessionTitleOutcome::Generated { title } = &result.outcome else {
        return Ok(());
    };
    // A native Agent may supply a title without a Worker model call.
    if talos_types::normalize_session_title(title).as_ref() != Some(title) {
        return Err(invalid());
    }
    Ok(())
}

#[cfg(test)]
#[path = "session_title_pb_tests.rs"]
mod tests;
