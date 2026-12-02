//! Typed projection of official native management values; protocol metadata stays private.

use agent_client_protocol::v2::schema as acp;
use talos_agent::AgentResult;
use talos_agent_api::*;
use talos_error::{ErrorCode, TalosError};

pub(super) fn config_options(options: &[acp::SessionConfigOption]) -> Vec<AgentNativeConfigOption> {
    options
        .iter()
        .map(|option| AgentNativeConfigOption {
            config_id: option.config_id.0.to_string(),
            name: option.name.clone(),
            description: option.description.clone(),
            category: option.category.as_ref().map(|category| match category {
                acp::SessionConfigOptionCategory::Mode => AgentNativeConfigCategory::Mode,
                acp::SessionConfigOptionCategory::Model => AgentNativeConfigCategory::Model,
                acp::SessionConfigOptionCategory::ModelConfig => {
                    AgentNativeConfigCategory::ModelConfig
                }
                acp::SessionConfigOptionCategory::ThoughtLevel => {
                    AgentNativeConfigCategory::ThoughtLevel
                }
                acp::SessionConfigOptionCategory::Speed => AgentNativeConfigCategory::Speed,
                acp::SessionConfigOptionCategory::Other(kind) => {
                    AgentNativeConfigCategory::Unsupported { kind: kind.clone() }
                }
                _ => AgentNativeConfigCategory::Unsupported {
                    kind: "unknown".into(),
                },
            }),
            kind: match &option.kind {
                acp::SessionConfigKind::Select(select) => AgentNativeConfigKind::Select {
                    current_value: select.current_value.0.to_string(),
                    options: match &select.options {
                        acp::SessionConfigSelectOptions::Ungrouped(options) => {
                            AgentNativeConfigChoices::Ungrouped(
                                options.iter().map(choice).collect(),
                            )
                        }
                        acp::SessionConfigSelectOptions::Grouped(groups) => {
                            AgentNativeConfigChoices::Grouped(
                                groups
                                    .iter()
                                    .map(|group| AgentNativeConfigGroup {
                                        group_id: group.group_id.0.to_string(),
                                        name: group.name.clone(),
                                        options: group.options.iter().map(choice).collect(),
                                    })
                                    .collect(),
                            )
                        }
                        _ => {
                            return AgentNativeConfigOption {
                                config_id: option.config_id.0.to_string(),
                                name: option.name.clone(),
                                description: option.description.clone(),
                                category: None,
                                kind: AgentNativeConfigKind::Unsupported {
                                    kind: "unknownSelectOptions".into(),
                                },
                            }
                        }
                    },
                },
                acp::SessionConfigKind::Boolean(toggle) => AgentNativeConfigKind::Boolean {
                    current_value: toggle.current_value,
                },
                acp::SessionConfigKind::Other(other) => AgentNativeConfigKind::Unsupported {
                    kind: other.type_.clone(),
                },
                _ => AgentNativeConfigKind::Unsupported {
                    kind: "unknown".into(),
                },
            },
        })
        .collect()
}

fn choice(option: &acp::SessionConfigSelectOption) -> AgentNativeConfigChoice {
    AgentNativeConfigChoice {
        value: option.value.0.to_string(),
        name: option.name.clone(),
        description: option.description.clone(),
    }
}

pub(super) fn config_value(value: &AgentNativeConfigValue) -> acp::SessionConfigOptionValue {
    match value {
        AgentNativeConfigValue::Id { value } => acp::SessionConfigOptionValue::from(value.as_str()),
        AgentNativeConfigValue::Boolean { value } => acp::SessionConfigOptionValue::from(*value),
    }
}

pub(super) fn init_values(
    values: &[AgentNativeInitialConfigOption],
) -> Vec<acp::InitialSessionConfigOption> {
    values
        .iter()
        .map(|entry| {
            acp::InitialSessionConfigOption::new(
                entry.config_id.as_str(),
                config_value(&entry.value),
            )
        })
        .collect()
}

pub(super) fn validate_config(
    options: &[acp::SessionConfigOption],
    id: &str,
    value: &AgentNativeConfigValue,
) -> AgentResult<()> {
    let option = options
        .iter()
        .find(|option| option.config_id.0.as_ref() == id)
        .ok_or_else(|| {
            TalosError::new(
                ErrorCode::InvalidRequest,
                "Native configuration option is not advertised",
            )
        })?;
    let valid = match (&option.kind, value) {
        (acp::SessionConfigKind::Boolean(_), AgentNativeConfigValue::Boolean { .. }) => true,
        (acp::SessionConfigKind::Select(select), AgentNativeConfigValue::Id { value }) => {
            match &select.options {
                acp::SessionConfigSelectOptions::Ungrouped(options) => options
                    .iter()
                    .any(|option| option.value.0.as_ref() == value),
                acp::SessionConfigSelectOptions::Grouped(groups) => groups
                    .iter()
                    .flat_map(|group| &group.options)
                    .any(|option| option.value.0.as_ref() == value),
                _ => false,
            }
        }
        _ => false,
    };
    if !valid {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Native configuration value does not match an advertised option",
        ));
    }
    Ok(())
}

pub(super) fn commands(commands: &[acp::AvailableCommand]) -> Vec<AgentNativeAvailableCommand> {
    commands
        .iter()
        .map(|command| match command {
            acp::AvailableCommand::Command(command) => AgentNativeAvailableCommand::Command {
                name: command.name.clone(),
                description: command.description.clone(),
                input: command.input.as_ref().map(|input| match input {
                    acp::AvailableCommandInput::Text(text) => AgentNativeCommandInput::Text {
                        hint: text.hint.clone(),
                    },
                    acp::AvailableCommandInput::Other(other) => {
                        AgentNativeCommandInput::Unsupported {
                            kind: other.type_.clone(),
                        }
                    }
                    _ => AgentNativeCommandInput::Unsupported {
                        kind: "unknown".into(),
                    },
                }),
            },
            acp::AvailableCommand::Skill(skill) => AgentNativeAvailableCommand::Skill {
                name: skill.name.clone(),
                description: skill.description.clone(),
                path: skill
                    .path
                    .as_ref()
                    .map(|path| path.0.to_string_lossy().into_owned()),
            },
            acp::AvailableCommand::Other(other) => AgentNativeAvailableCommand::Unsupported {
                kind: other.type_.clone(),
                name: other.name.clone(),
                description: other.description.clone(),
            },
            _ => AgentNativeAvailableCommand::Unsupported {
                kind: "unknown".into(),
                name: String::new(),
                description: String::new(),
            },
        })
        .collect()
}

pub(super) fn info(info: &acp::SessionInfo) -> AgentNativeSessionInfo {
    AgentNativeSessionInfo {
        session_id: info.session_id.0.to_string(),
        cwd: info.cwd.0.to_string_lossy().into_owned(),
        additional_directories: info
            .additional_directories
            .iter()
            .map(|path| path.0.to_string_lossy().into_owned())
            .collect(),
        title: info.title.clone(),
        updated_at: info.updated_at.clone(),
        archived: info.archived,
    }
}

pub(super) fn archive_filter(filter: AgentNativeArchiveFilter) -> acp::SessionArchiveFilter {
    match filter {
        AgentNativeArchiveFilter::Exclude => acp::SessionArchiveFilter::Exclude,
        AgentNativeArchiveFilter::Include => acp::SessionArchiveFilter::Include,
        AgentNativeArchiveFilter::Only => acp::SessionArchiveFilter::Only,
    }
}

pub(super) async fn state(
    state: &acp::StateUpdate,
    output: &crate::output::Output,
) -> AgentResult<AgentNativeSessionState> {
    let background = crate::activity::background(state);
    Ok(match state {
        acp::StateUpdate::Running(_) => AgentNativeSessionState::Running { background },
        acp::StateUpdate::RequiresAction(_) => {
            AgentNativeSessionState::RequiresAction { background }
        }
        acp::StateUpdate::Unknown(_) => AgentNativeSessionState::Unknown { background },
        acp::StateUpdate::Idle(idle) => {
            let mut presentation = AgentSessionPresentation::default();
            crate::presentation::update(
                &acp::SessionUpdate::StateUpdate(state.clone()),
                &mut presentation,
                output,
            )
            .await?;
            AgentNativeSessionState::Idle {
                background,
                usage: presentation.usage.and_then(|usage| usage.tokens),
                stop_reason: idle.stop_reason.as_ref().map(|reason| {
                    Box::new(match reason {
                        acp::StopReason::EndTurn => AgentNativeStopReason::EndTurn,
                        acp::StopReason::MaxTokens => AgentNativeStopReason::MaxTokens,
                        acp::StopReason::MaxTurnRequests => AgentNativeStopReason::MaxTurnRequests,
                        acp::StopReason::Refusal => AgentNativeStopReason::Refusal,
                        acp::StopReason::Cancelled => AgentNativeStopReason::Cancelled,
                        acp::StopReason::Error(error) => AgentNativeStopReason::Error {
                            error: error.error.as_ref().map(|error| {
                                super::protocol_error((**error).clone().into()).to_api_error()
                            }),
                        },
                        acp::StopReason::Other(other) => AgentNativeStopReason::Unsupported {
                            kind: other.stop_reason.clone(),
                        },
                        _ => AgentNativeStopReason::Unsupported {
                            kind: "unknown".into(),
                        },
                    })
                }),
            }
        }
        acp::StateUpdate::Other(other) => AgentNativeSessionState::Unsupported {
            kind: other.state.clone(),
        },
        _ => AgentNativeSessionState::Unsupported {
            kind: "unknown".into(),
        },
    })
}

pub(super) fn llm_protocol(protocol: &acp::LlmProtocol) -> AgentNativeLlmProtocol {
    match protocol {
        acp::LlmProtocol::Anthropic => AgentNativeLlmProtocol::Anthropic,
        acp::LlmProtocol::OpenAi => AgentNativeLlmProtocol::OpenAi,
        acp::LlmProtocol::Azure => AgentNativeLlmProtocol::Azure,
        acp::LlmProtocol::Vertex => AgentNativeLlmProtocol::Vertex,
        acp::LlmProtocol::Bedrock => AgentNativeLlmProtocol::Bedrock,
        acp::LlmProtocol::Other(kind) => AgentNativeLlmProtocol::Unsupported { kind: kind.clone() },
        _ => AgentNativeLlmProtocol::Unsupported {
            kind: "unknown".into(),
        },
    }
}

pub(super) fn provider_protocol(
    protocol: &AgentNativeLlmProtocol,
) -> AgentResult<acp::LlmProtocol> {
    Ok(match protocol {
        AgentNativeLlmProtocol::Anthropic => acp::LlmProtocol::Anthropic,
        AgentNativeLlmProtocol::OpenAi => acp::LlmProtocol::OpenAi,
        AgentNativeLlmProtocol::Azure => acp::LlmProtocol::Azure,
        AgentNativeLlmProtocol::Vertex => acp::LlmProtocol::Vertex,
        AgentNativeLlmProtocol::Bedrock => acp::LlmProtocol::Bedrock,
        AgentNativeLlmProtocol::Unsupported { .. } => {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Native provider protocol is not supported by this client",
            ))
        }
    })
}

pub(super) fn providers(providers: &[acp::ProviderInfo]) -> Vec<AgentNativeProviderInfo> {
    providers
        .iter()
        .map(|provider| AgentNativeProviderInfo {
            provider_id: provider.provider_id.0.to_string(),
            supported: provider.supported.iter().map(llm_protocol).collect(),
            required: provider.required,
            current: provider
                .current
                .as_ref()
                .map(|config| AgentNativeProviderConfig {
                    api_type: llm_protocol(&config.api_type),
                    base_url: config.base_url.clone(),
                }),
        })
        .collect()
}

pub(super) fn auth_status(response: &acp::AuthStatusResponse) -> AgentNativeSessionResult {
    AgentNativeSessionResult::AuthStatus {
        state: match &response.state {
            acp::AuthState::Authenticated => AgentNativeAuthState::Authenticated,
            acp::AuthState::Unauthenticated => AgentNativeAuthState::Unauthenticated,
            acp::AuthState::NotRequired => AgentNativeAuthState::NotRequired,
            acp::AuthState::Unknown => AgentNativeAuthState::Unknown,
            acp::AuthState::Other(kind) => AgentNativeAuthState::Unsupported { kind: kind.clone() },
            _ => AgentNativeAuthState::Unsupported {
                kind: "unknown".into(),
            },
        },
        accounts: response
            .accounts
            .iter()
            .map(|account| AgentNativeAuthAccount {
                label: account.label.clone(),
                description: account.description.clone(),
                active: account.active,
                name: account.name.clone(),
                email: account.email.clone(),
                organization: account.organization.clone(),
            })
            .collect(),
    }
}

#[cfg(test)]
#[path = "native_mapping_tests.rs"]
mod tests;
