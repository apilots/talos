use super::*;
use prost::Message;

fn roundtrip_command(value: AgentNativeSessionCommand) {
    let wire = encode_command(value.clone()).encode_to_vec();
    assert_eq!(
        decode_command(pb::AgentNativeSessionCommand::decode(wire.as_slice()).unwrap()).unwrap(),
        value
    );
}

fn roundtrip_result(value: AgentNativeSessionResult) {
    let wire = encode_result(value.clone()).encode_to_vec();
    assert_eq!(
        decode_result(pb::AgentNativeSessionResult::decode(wire.as_slice()).unwrap()).unwrap(),
        value
    );
}

fn options() -> Vec<AgentNativeConfigOption> {
    vec![
        AgentNativeConfigOption {
            config_id: "model".into(),
            name: "Model".into(),
            description: Some("Exact ID".into()),
            category: Some(AgentNativeConfigCategory::Model),
            kind: AgentNativeConfigKind::Select {
                current_value: "first".into(),
                options: AgentNativeConfigChoices::Grouped(vec![AgentNativeConfigGroup {
                    group_id: "vendor".into(),
                    name: "Vendor models".into(),
                    options: vec![AgentNativeConfigChoice {
                        value: "first".into(),
                        name: "First".into(),
                        description: Some("Retained description".into()),
                    }],
                }]),
            },
        },
        AgentNativeConfigOption {
            config_id: "plain".into(),
            name: "Plain".into(),
            description: None,
            category: None,
            kind: AgentNativeConfigKind::Select {
                current_value: String::new(),
                options: AgentNativeConfigChoices::Ungrouped(Vec::new()),
            },
        },
        AgentNativeConfigOption {
            config_id: "flag".into(),
            name: "Flag".into(),
            description: None,
            category: Some(AgentNativeConfigCategory::Unsupported {
                kind: "vendor-category".into(),
            }),
            kind: AgentNativeConfigKind::Boolean {
                current_value: false,
            },
        },
        AgentNativeConfigOption {
            config_id: "future".into(),
            name: "Future".into(),
            description: None,
            category: Some(AgentNativeConfigCategory::Speed),
            kind: AgentNativeConfigKind::Unsupported {
                kind: "vendor-control".into(),
            },
        },
    ]
}

fn commands() -> Vec<AgentNativeAvailableCommand> {
    vec![
        AgentNativeAvailableCommand::Command {
            name: "explain".into(),
            description: "Explain".into(),
            input: Some(AgentNativeCommandInput::Text {
                hint: "Question".into(),
            }),
        },
        AgentNativeAvailableCommand::Command {
            name: "future".into(),
            description: "Future".into(),
            input: Some(AgentNativeCommandInput::Unsupported {
                kind: "future-input".into(),
            }),
        },
        AgentNativeAvailableCommand::Skill {
            name: "skill".into(),
            description: "Native skill".into(),
            path: Some("/trusted/skill/SKILL.md".into()),
        },
        AgentNativeAvailableCommand::Unsupported {
            kind: "future-command".into(),
            name: "unknown".into(),
            description: "Retained".into(),
        },
    ]
}

#[test]
fn native_commands_preserve_empty_cursor_filters_setup_presence_and_typed_configuration() {
    for command in [
        AgentNativeSessionCommand::Capabilities,
        AgentNativeSessionCommand::Providers,
        AgentNativeSessionCommand::Cursors,
        AgentNativeSessionCommand::AuthStatus,
        AgentNativeSessionCommand::DisableProvider {
            provider_id: "provider".into(),
        },
    ] {
        roundtrip_command(command);
    }
    let initial = vec![
        AgentNativeInitialConfigOption {
            config_id: "model".into(),
            value: AgentNativeConfigValue::Id {
                value: String::new(),
            },
        },
        AgentNativeInitialConfigOption {
            config_id: "flag".into(),
            value: AgentNativeConfigValue::Boolean { value: false },
        },
    ];
    for config_options in [None, Some(Vec::new()), Some(initial)] {
        roundtrip_command(AgentNativeSessionCommand::New {
            config_options: config_options.clone(),
        });
        for target in [
            AgentNativeSessionTarget::Current,
            AgentNativeSessionTarget::ListEntry {
                session_id: "native".into(),
                page_cursor: Some(String::new()),
                archived: Some(AgentNativeArchiveFilter::Only),
            },
        ] {
            for command in [
                AgentNativeSessionCommand::Status {
                    target: target.clone(),
                },
                AgentNativeSessionCommand::Options {
                    target: Some(target.clone()),
                },
                AgentNativeSessionCommand::SetTitle {
                    target: target.clone(),
                    title: "Normalized title".into(),
                },
                AgentNativeSessionCommand::Fork {
                    target: target.clone(),
                    cursor_id: Some(String::new()),
                    config_options: config_options.clone(),
                },
                AgentNativeSessionCommand::Open {
                    target: target.clone(),
                    config_options: config_options.clone(),
                },
                AgentNativeSessionCommand::Archive {
                    target: target.clone(),
                    archived: false,
                },
                AgentNativeSessionCommand::Delete {
                    target: target.clone(),
                },
                AgentNativeSessionCommand::Close { target },
            ] {
                roundtrip_command(command);
            }
        }
    }
    for archived in [
        None,
        Some(AgentNativeArchiveFilter::Exclude),
        Some(AgentNativeArchiveFilter::Include),
        Some(AgentNativeArchiveFilter::Only),
    ] {
        for cursor in [None, Some(String::new())] {
            roundtrip_command(AgentNativeSessionCommand::List { cursor, archived });
        }
    }
    roundtrip_command(AgentNativeSessionCommand::Options { target: None });
    for value in [
        AgentNativeConfigValue::Id {
            value: "selected".into(),
        },
        AgentNativeConfigValue::Boolean { value: false },
    ] {
        roundtrip_command(AgentNativeSessionCommand::SetConfig {
            config_id: "config".into(),
            value,
        });
    }
    roundtrip_command(AgentNativeSessionCommand::SetProvider {
        provider_id: "provider".into(),
        api_type: AgentNativeLlmProtocol::Azure,
        base_url: "https://example.test/v1".into(),
        headers: std::collections::BTreeMap::from([("X-Explicit".into(), "caller-value".into())]),
    });
}

#[test]
fn native_results_preserve_metadata_options_commands_and_all_acknowledgements() {
    for result in [
        AgentNativeSessionResult::Capabilities {
            capabilities: AgentNativeSessionCapabilities {
                new: true,
                status: true,
                set_config: true,
                fork: true,
                delete: true,
                open: true,
                providers: true,
                auth_status: true,
                ..Default::default()
            },
        },
        AgentNativeSessionResult::List {
            data: vec![AgentNativeSessionInfo {
                session_id: "native".into(),
                cwd: "/trusted".into(),
                additional_directories: vec!["/skills".into()],
                title: Some(String::new()),
                updated_at: Some("2026-12-02T12:34:56.123456789+08:00".into()),
                archived: Some(false),
            }],
            next_cursor: Some(String::new()),
        },
        AgentNativeSessionResult::Options {
            config_options: options(),
            available_commands: commands(),
        },
        AgentNativeSessionResult::Fork {
            session_id: "fork".into(),
            config_options: options(),
            available_commands: commands(),
        },
        AgentNativeSessionResult::Opened {
            session_id: "opened".into(),
            config_options: options(),
            available_commands: commands(),
        },
        AgentNativeSessionResult::Configured {
            config_options: options(),
        },
        AgentNativeSessionResult::Title {
            title: "Stored title".into(),
        },
        AgentNativeSessionResult::Archived { archived: false },
        AgentNativeSessionResult::Deleted,
        AgentNativeSessionResult::Closed,
        AgentNativeSessionResult::ProviderConfigured,
        AgentNativeSessionResult::ProviderDisabled,
    ] {
        roundtrip_result(result);
    }
}

#[test]
fn native_status_preserves_unknown_background_full_width_usage_and_stop_reason_presence() {
    let usage = AgentExternalTokenUsage {
        total_tokens: Some(u64::MAX),
        input_tokens: Some(1),
        output_tokens: Some(2),
        thought_tokens: None,
        cached_read_tokens: Some(3),
        cached_write_tokens: Some(4),
    };
    for background in [
        None,
        Some(Vec::new()),
        Some(vec![
            AgentBackgroundWork::ToolCall {
                tool_call_id: "tool".into(),
            },
            AgentBackgroundWork::Terminal {
                terminal_id: "term".into(),
            },
            AgentBackgroundWork::Child {
                session_id: "child".into(),
            },
            AgentBackgroundWork::Other {
                kind: "other".into(),
            },
        ]),
    ] {
        for state in [
            AgentNativeSessionState::Running {
                background: background.clone(),
            },
            AgentNativeSessionState::RequiresAction {
                background: background.clone(),
            },
            AgentNativeSessionState::Unknown {
                background: background.clone(),
            },
            AgentNativeSessionState::Unsupported {
                kind: "future".into(),
            },
        ] {
            roundtrip_result(AgentNativeSessionResult::Status {
                status: AgentNativeSessionStatus::Open,
                state: Some(state),
            });
        }
        for reason in [
            None,
            Some(AgentNativeStopReason::EndTurn),
            Some(AgentNativeStopReason::MaxTokens),
            Some(AgentNativeStopReason::MaxTurnRequests),
            Some(AgentNativeStopReason::Refusal),
            Some(AgentNativeStopReason::Cancelled),
            Some(AgentNativeStopReason::Error { error: None }),
            Some(AgentNativeStopReason::Error {
                error: Some(
                    TalosError::new(ErrorCode::ProviderUnavailable, "Native request failed.")
                        .to_api_error(),
                ),
            }),
            Some(AgentNativeStopReason::Unsupported {
                kind: "vendor".into(),
            }),
        ] {
            roundtrip_result(AgentNativeSessionResult::Status {
                status: AgentNativeSessionStatus::Saved,
                state: Some(AgentNativeSessionState::Idle {
                    stop_reason: reason.map(Box::new),
                    usage: Some(usage.clone()),
                    background: background.clone(),
                }),
            });
        }
    }
    roundtrip_result(AgentNativeSessionResult::Status {
        status: AgentNativeSessionStatus::Unsupported {
            kind: "vendor".into(),
        },
        state: None,
    });
}

#[test]
fn provider_cursor_and_read_only_auth_values_survive_protobuf_without_secret_sidecars() {
    let supported = vec![
        AgentNativeLlmProtocol::Anthropic,
        AgentNativeLlmProtocol::OpenAi,
        AgentNativeLlmProtocol::Azure,
        AgentNativeLlmProtocol::Vertex,
        AgentNativeLlmProtocol::Bedrock,
        AgentNativeLlmProtocol::Unsupported {
            kind: "future".into(),
        },
    ];
    roundtrip_result(AgentNativeSessionResult::Providers {
        providers: vec![
            AgentNativeProviderInfo {
                provider_id: "disabled".into(),
                supported: supported.clone(),
                required: false,
                current: None,
            },
            AgentNativeProviderInfo {
                provider_id: "configured".into(),
                supported,
                required: true,
                current: Some(AgentNativeProviderConfig {
                    api_type: AgentNativeLlmProtocol::OpenAi,
                    base_url: "https://example.test/".into(),
                }),
            },
        ],
    });
    for position in [
        AgentNativeCursorPosition::Before,
        AgentNativeCursorPosition::After,
        AgentNativeCursorPosition::Unsupported {
            kind: "future".into(),
        },
    ] {
        for anchor in [
            AgentNativeCursorAnchor::UserMessage {
                message_id: "m".into(),
                position: position.clone(),
            },
            AgentNativeCursorAnchor::AgentMessage {
                message_id: "m".into(),
                position: position.clone(),
            },
            AgentNativeCursorAnchor::AgentThought {
                message_id: "m".into(),
                position: position.clone(),
            },
            AgentNativeCursorAnchor::SessionMessage {
                message_id: "m".into(),
                position: position.clone(),
            },
            AgentNativeCursorAnchor::ToolCall {
                tool_call_id: "t".into(),
                position: position.clone(),
            },
            AgentNativeCursorAnchor::Compaction {
                compaction_id: "c".into(),
                position: position.clone(),
            },
            AgentNativeCursorAnchor::Unsupported {
                kind: "future".into(),
            },
        ] {
            roundtrip_result(AgentNativeSessionResult::Cursors {
                cursors: vec![AgentNativeCursor {
                    cursor_id: "opaque".into(),
                    anchor,
                    capabilities: AgentNativeCursorCapabilities { fork: true },
                }],
            });
        }
    }
    for state in [
        AgentNativeAuthState::Authenticated,
        AgentNativeAuthState::Unauthenticated,
        AgentNativeAuthState::NotRequired,
        AgentNativeAuthState::Unknown,
        AgentNativeAuthState::Unsupported {
            kind: "future".into(),
        },
    ] {
        roundtrip_result(AgentNativeSessionResult::AuthStatus {
            state,
            accounts: vec![AgentNativeAuthAccount {
                label: "Profile".into(),
                description: None,
                active: Some(false),
                name: Some("Name".into()),
                email: Some("owner@example.test".into()),
                organization: Some("Organization".into()),
            }],
        });
    }
}

#[test]
fn malformed_native_oneofs_and_unknown_archive_filters_fail_explicitly() {
    assert!(
        decode_command(pb::AgentNativeSessionCommand { command: None })
            .unwrap_err()
            .is_code(ErrorCode::InvalidRequest)
    );
    assert!(decode_result(pb::AgentNativeSessionResult { value: None })
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
    for archived in [0, 999] {
        let mut command = encode_command(AgentNativeSessionCommand::List {
            cursor: None,
            archived: None,
        });
        let Some(pb::agent_native_session_command::Command::List(value)) = &mut command.command
        else {
            unreachable!()
        };
        value.archived = Some(archived);
        assert!(decode_command(command)
            .unwrap_err()
            .is_code(ErrorCode::InvalidRequest));
    }
}
