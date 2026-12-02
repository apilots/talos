use super::*;

pub(super) fn encode_protocol(value: AgentNativeLlmProtocol) -> pb::AgentNativeLlmProtocol {
    use pb::agent_native_llm_protocol::Protocol;
    pb::AgentNativeLlmProtocol {
        protocol: Some(match value {
            AgentNativeLlmProtocol::Anthropic => Protocol::Anthropic(pb::Empty {}),
            AgentNativeLlmProtocol::OpenAi => Protocol::OpenAi(pb::Empty {}),
            AgentNativeLlmProtocol::Azure => Protocol::Azure(pb::Empty {}),
            AgentNativeLlmProtocol::Vertex => Protocol::Vertex(pb::Empty {}),
            AgentNativeLlmProtocol::Bedrock => Protocol::Bedrock(pb::Empty {}),
            AgentNativeLlmProtocol::Unsupported { kind } => Protocol::UnsupportedKind(kind),
        }),
    }
}

pub(super) fn decode_protocol(
    value: pb::AgentNativeLlmProtocol,
) -> TalosResult<AgentNativeLlmProtocol> {
    use pb::agent_native_llm_protocol::Protocol;
    Ok(match value.protocol.ok_or_else(invalid)? {
        Protocol::Anthropic(_) => AgentNativeLlmProtocol::Anthropic,
        Protocol::OpenAi(_) => AgentNativeLlmProtocol::OpenAi,
        Protocol::Azure(_) => AgentNativeLlmProtocol::Azure,
        Protocol::Vertex(_) => AgentNativeLlmProtocol::Vertex,
        Protocol::Bedrock(_) => AgentNativeLlmProtocol::Bedrock,
        Protocol::UnsupportedKind(kind) => AgentNativeLlmProtocol::Unsupported { kind },
    })
}

pub(super) fn encode_provider(value: AgentNativeProviderInfo) -> pb::AgentNativeProviderInfo {
    pb::AgentNativeProviderInfo {
        provider_id: value.provider_id,
        required: value.required,
        supported: value.supported.into_iter().map(encode_protocol).collect(),
        current: value.current.map(|config| pb::AgentNativeProviderConfig {
            api_type: Some(encode_protocol(config.api_type)),
            base_url: config.base_url,
        }),
    }
}

pub(super) fn decode_provider(
    value: pb::AgentNativeProviderInfo,
) -> TalosResult<AgentNativeProviderInfo> {
    Ok(AgentNativeProviderInfo {
        provider_id: value.provider_id,
        required: value.required,
        supported: value
            .supported
            .into_iter()
            .map(decode_protocol)
            .collect::<TalosResult<_>>()?,
        current: value
            .current
            .map(|config| -> TalosResult<_> {
                Ok(AgentNativeProviderConfig {
                    api_type: decode_protocol(config.api_type.ok_or_else(invalid)?)?,
                    base_url: config.base_url,
                })
            })
            .transpose()?,
    })
}

pub(super) fn encode_cursor(value: AgentNativeCursor) -> pb::AgentNativeCursor {
    use pb::agent_native_cursor_anchor::Anchor;
    let entry = |entity_id, position| pb::AgentNativeCursorAnchorEntry {
        entity_id,
        position: Some(encode_position(position)),
    };
    pb::AgentNativeCursor {
        cursor_id: value.cursor_id,
        capabilities: Some(pb::AgentNativeCursorCapabilities {
            fork: value.capabilities.fork,
        }),
        anchor: Some(pb::AgentNativeCursorAnchor {
            anchor: Some(match value.anchor {
                AgentNativeCursorAnchor::UserMessage {
                    message_id,
                    position,
                } => Anchor::UserMessage(entry(message_id, position)),
                AgentNativeCursorAnchor::AgentMessage {
                    message_id,
                    position,
                } => Anchor::AgentMessage(entry(message_id, position)),
                AgentNativeCursorAnchor::AgentThought {
                    message_id,
                    position,
                } => Anchor::AgentThought(entry(message_id, position)),
                AgentNativeCursorAnchor::SessionMessage {
                    message_id,
                    position,
                } => Anchor::SessionMessage(entry(message_id, position)),
                AgentNativeCursorAnchor::ToolCall {
                    tool_call_id,
                    position,
                } => Anchor::ToolCall(entry(tool_call_id, position)),
                AgentNativeCursorAnchor::Compaction {
                    compaction_id,
                    position,
                } => Anchor::Compaction(entry(compaction_id, position)),
                AgentNativeCursorAnchor::Unsupported { kind } => Anchor::UnsupportedKind(kind),
            }),
        }),
    }
}

pub(super) fn decode_cursor(value: pb::AgentNativeCursor) -> TalosResult<AgentNativeCursor> {
    use pb::agent_native_cursor_anchor::Anchor;
    let position =
        |value: Option<pb::AgentNativeCursorPosition>| decode_position(value.ok_or_else(invalid)?);
    Ok(AgentNativeCursor {
        cursor_id: value.cursor_id,
        capabilities: AgentNativeCursorCapabilities {
            fork: value.capabilities.ok_or_else(invalid)?.fork,
        },
        anchor: match value
            .anchor
            .ok_or_else(invalid)?
            .anchor
            .ok_or_else(invalid)?
        {
            Anchor::UserMessage(value) => AgentNativeCursorAnchor::UserMessage {
                message_id: value.entity_id,
                position: position(value.position)?,
            },
            Anchor::AgentMessage(value) => AgentNativeCursorAnchor::AgentMessage {
                message_id: value.entity_id,
                position: position(value.position)?,
            },
            Anchor::AgentThought(value) => AgentNativeCursorAnchor::AgentThought {
                message_id: value.entity_id,
                position: position(value.position)?,
            },
            Anchor::SessionMessage(value) => AgentNativeCursorAnchor::SessionMessage {
                message_id: value.entity_id,
                position: position(value.position)?,
            },
            Anchor::ToolCall(value) => AgentNativeCursorAnchor::ToolCall {
                tool_call_id: value.entity_id,
                position: position(value.position)?,
            },
            Anchor::Compaction(value) => AgentNativeCursorAnchor::Compaction {
                compaction_id: value.entity_id,
                position: position(value.position)?,
            },
            Anchor::UnsupportedKind(kind) => AgentNativeCursorAnchor::Unsupported { kind },
        },
    })
}

fn encode_position(value: AgentNativeCursorPosition) -> pb::AgentNativeCursorPosition {
    use pb::agent_native_cursor_position::Position;
    pb::AgentNativeCursorPosition {
        position: Some(match value {
            AgentNativeCursorPosition::Before => Position::Before(pb::Empty {}),
            AgentNativeCursorPosition::After => Position::After(pb::Empty {}),
            AgentNativeCursorPosition::Unsupported { kind } => Position::UnsupportedKind(kind),
        }),
    }
}

fn decode_position(value: pb::AgentNativeCursorPosition) -> TalosResult<AgentNativeCursorPosition> {
    use pb::agent_native_cursor_position::Position;
    Ok(match value.position.ok_or_else(invalid)? {
        Position::Before(_) => AgentNativeCursorPosition::Before,
        Position::After(_) => AgentNativeCursorPosition::After,
        Position::UnsupportedKind(kind) => AgentNativeCursorPosition::Unsupported { kind },
    })
}

pub(super) fn encode_auth(
    value: AgentNativeAuthState,
    accounts: Vec<AgentNativeAuthAccount>,
) -> pb::AgentNativeAuthStatusResult {
    use pb::agent_native_auth_state::State;
    pb::AgentNativeAuthStatusResult {
        state: Some(pb::AgentNativeAuthState {
            state: Some(match value {
                AgentNativeAuthState::Authenticated => State::Authenticated(pb::Empty {}),
                AgentNativeAuthState::Unauthenticated => State::Unauthenticated(pb::Empty {}),
                AgentNativeAuthState::NotRequired => State::NotRequired(pb::Empty {}),
                AgentNativeAuthState::Unknown => State::Unknown(pb::Empty {}),
                AgentNativeAuthState::Unsupported { kind } => State::UnsupportedKind(kind),
            }),
        }),
        accounts: accounts
            .into_iter()
            .map(|account| pb::AgentNativeAuthAccount {
                label: account.label,
                description: account.description,
                active: account.active,
                name: account.name,
                email: account.email,
                organization: account.organization,
            })
            .collect(),
    }
}

pub(super) fn decode_auth(
    value: pb::AgentNativeAuthStatusResult,
) -> TalosResult<AgentNativeSessionResult> {
    use pb::agent_native_auth_state::State;
    Ok(AgentNativeSessionResult::AuthStatus {
        state: match value.state.ok_or_else(invalid)?.state.ok_or_else(invalid)? {
            State::Authenticated(_) => AgentNativeAuthState::Authenticated,
            State::Unauthenticated(_) => AgentNativeAuthState::Unauthenticated,
            State::NotRequired(_) => AgentNativeAuthState::NotRequired,
            State::Unknown(_) => AgentNativeAuthState::Unknown,
            State::UnsupportedKind(kind) => AgentNativeAuthState::Unsupported { kind },
        },
        accounts: value
            .accounts
            .into_iter()
            .map(|account| AgentNativeAuthAccount {
                label: account.label,
                description: account.description,
                active: account.active,
                name: account.name,
                email: account.email,
                organization: account.organization,
            })
            .collect(),
    })
}
