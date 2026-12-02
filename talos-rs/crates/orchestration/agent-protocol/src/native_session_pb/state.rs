use super::*;

pub(super) fn encode_status(value: AgentNativeSessionStatus) -> pb::AgentNativeSessionStatus {
    use pb::agent_native_session_status::Status;
    pb::AgentNativeSessionStatus {
        status: Some(match value {
            AgentNativeSessionStatus::Open => Status::Open(pb::Empty {}),
            AgentNativeSessionStatus::Saved => Status::Saved(pb::Empty {}),
            AgentNativeSessionStatus::Unsupported { kind } => Status::UnsupportedKind(kind),
        }),
    }
}

pub(super) fn decode_status(
    value: pb::AgentNativeSessionStatus,
) -> TalosResult<AgentNativeSessionStatus> {
    use pb::agent_native_session_status::Status;
    Ok(match value.status.ok_or_else(invalid)? {
        Status::Open(_) => AgentNativeSessionStatus::Open,
        Status::Saved(_) => AgentNativeSessionStatus::Saved,
        Status::UnsupportedKind(kind) => AgentNativeSessionStatus::Unsupported { kind },
    })
}

pub(super) fn encode_state(value: AgentNativeSessionState) -> pb::AgentNativeSessionState {
    use crate::activity_pb::encode_background_snapshot;
    use pb::agent_native_session_state::State;
    pb::AgentNativeSessionState {
        state: Some(match value {
            AgentNativeSessionState::Running { background } => {
                State::Running(pb::AgentNativeBackgroundState {
                    background: background.map(encode_background_snapshot),
                })
            }
            AgentNativeSessionState::RequiresAction { background } => {
                State::RequiresAction(pb::AgentNativeBackgroundState {
                    background: background.map(encode_background_snapshot),
                })
            }
            AgentNativeSessionState::Unknown { background } => {
                State::Unknown(pb::AgentNativeBackgroundState {
                    background: background.map(encode_background_snapshot),
                })
            }
            AgentNativeSessionState::Idle {
                stop_reason,
                usage,
                background,
            } => State::Idle(Box::new(pb::AgentNativeIdleState {
                stop_reason: stop_reason.map(|reason| encode_stop(*reason)),
                usage: usage.map(|usage| pb::AgentExternalTokenUsage {
                    total_tokens: usage.total_tokens,
                    input_tokens: usage.input_tokens,
                    output_tokens: usage.output_tokens,
                    thought_tokens: usage.thought_tokens,
                    cached_read_tokens: usage.cached_read_tokens,
                    cached_write_tokens: usage.cached_write_tokens,
                }),
                background: background.map(encode_background_snapshot),
            })),
            AgentNativeSessionState::Unsupported { kind } => State::UnsupportedKind(kind),
        }),
    }
}

pub(super) fn decode_state(
    value: pb::AgentNativeSessionState,
) -> TalosResult<AgentNativeSessionState> {
    use crate::activity_pb::decode_background_snapshot;
    use pb::agent_native_session_state::State;
    Ok(match value.state.ok_or_else(invalid)? {
        State::Running(value) => AgentNativeSessionState::Running {
            background: value
                .background
                .map(decode_background_snapshot)
                .transpose()?,
        },
        State::RequiresAction(value) => AgentNativeSessionState::RequiresAction {
            background: value
                .background
                .map(decode_background_snapshot)
                .transpose()?,
        },
        State::Unknown(value) => AgentNativeSessionState::Unknown {
            background: value
                .background
                .map(decode_background_snapshot)
                .transpose()?,
        },
        State::Idle(value) => AgentNativeSessionState::Idle {
            stop_reason: value
                .stop_reason
                .map(decode_stop)
                .transpose()?
                .map(Box::new),
            usage: value.usage.map(|usage| AgentExternalTokenUsage {
                total_tokens: usage.total_tokens,
                input_tokens: usage.input_tokens,
                output_tokens: usage.output_tokens,
                thought_tokens: usage.thought_tokens,
                cached_read_tokens: usage.cached_read_tokens,
                cached_write_tokens: usage.cached_write_tokens,
            }),
            background: value
                .background
                .map(decode_background_snapshot)
                .transpose()?,
        },
        State::UnsupportedKind(kind) => AgentNativeSessionState::Unsupported { kind },
    })
}

fn encode_stop(value: AgentNativeStopReason) -> pb::AgentNativeStopReason {
    use pb::agent_native_stop_reason::Reason;
    pb::AgentNativeStopReason {
        reason: Some(match value {
            AgentNativeStopReason::EndTurn => Reason::EndTurn(pb::Empty {}),
            AgentNativeStopReason::MaxTokens => Reason::MaxTokens(pb::Empty {}),
            AgentNativeStopReason::MaxTurnRequests => Reason::MaxTurnRequests(pb::Empty {}),
            AgentNativeStopReason::Refusal => Reason::Refusal(pb::Empty {}),
            AgentNativeStopReason::Cancelled => Reason::Cancelled(pb::Empty {}),
            AgentNativeStopReason::Error { error } => Reason::Error(pb::AgentNativeStopError {
                error: error.map(crate::error_pb::encode_api_error),
            }),
            AgentNativeStopReason::Unsupported { kind } => Reason::UnsupportedKind(kind),
        }),
    }
}

fn decode_stop(value: pb::AgentNativeStopReason) -> TalosResult<AgentNativeStopReason> {
    use pb::agent_native_stop_reason::Reason;
    Ok(match value.reason.ok_or_else(invalid)? {
        Reason::EndTurn(_) => AgentNativeStopReason::EndTurn,
        Reason::MaxTokens(_) => AgentNativeStopReason::MaxTokens,
        Reason::MaxTurnRequests(_) => AgentNativeStopReason::MaxTurnRequests,
        Reason::Refusal(_) => AgentNativeStopReason::Refusal,
        Reason::Cancelled(_) => AgentNativeStopReason::Cancelled,
        Reason::Error(value) => AgentNativeStopReason::Error {
            error: value
                .error
                .map(crate::error_pb::decode_api_error)
                .transpose()?,
        },
        Reason::UnsupportedKind(kind) => AgentNativeStopReason::Unsupported { kind },
    })
}
