//! Typed Worker Fork request shared by both Harness transports.
use crate::{harness_pb, AgentSessionContext};
use agent_pb as pb;
use talos_error::{ErrorCode, TalosError, TalosResult};

#[derive(Debug, Clone)]
pub struct AgentSessionForkParams {
    pub source: AgentSessionContext,
    pub target: AgentSessionContext,
    pub at_turn_id: String,
}

pub fn encode_params(value: AgentSessionForkParams) -> pb::ForkSessionHistoryParams {
    pb::ForkSessionHistoryParams {
        source: Some(harness_pb::encode_session_context(value.source)),
        target: Some(harness_pb::encode_session_context(value.target)),
        at_turn_id: value.at_turn_id,
    }
}

pub fn decode_params(
    value: Option<pb::ForkSessionHistoryParams>,
    config: &talos_config::Config,
) -> TalosResult<AgentSessionForkParams> {
    let value = value.ok_or_else(|| {
        TalosError::new(ErrorCode::InvalidRequest, "Worker Fork request is missing.")
    })?;
    Ok(AgentSessionForkParams {
        source: harness_pb::decode_session_context(value.source, config)?,
        target: harness_pb::decode_session_context(value.target, config)?,
        at_turn_id: value.at_turn_id,
    })
}
