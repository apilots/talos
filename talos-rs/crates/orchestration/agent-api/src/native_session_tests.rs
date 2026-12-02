use super::*;

fn listed_target() -> AgentNativeSessionTarget {
    AgentNativeSessionTarget::ListEntry {
        session_id: "native-source".into(),
        page_cursor: Some(String::new()),
        archived: Some(AgentNativeArchiveFilter::Only),
    }
}

fn grouped_option() -> AgentNativeConfigOption {
    AgentNativeConfigOption {
        config_id: "vendor-model".into(),
        name: "Model".into(),
        description: Some("Choose a model.".into()),
        category: Some(AgentNativeConfigCategory::Model),
        kind: AgentNativeConfigKind::Select {
            current_value: "model-a".into(),
            options: AgentNativeConfigChoices::Grouped(vec![AgentNativeConfigGroup {
                group_id: "recommended".into(),
                name: "Recommended".into(),
                options: vec![AgentNativeConfigChoice {
                    value: "model-a".into(),
                    name: "Model A".into(),
                    description: Some("Supports reasoning.".into()),
                }],
            }]),
        },
    }
}

#[test]
fn native_session_commands_preserve_typed_targets_and_setup_intent() {
    let commands = vec![
        AgentNativeSessionCommand::Capabilities,
        AgentNativeSessionCommand::New {
            config_options: Some(vec![AgentNativeInitialConfigOption {
                config_id: "vendor-model".into(),
                value: AgentNativeConfigValue::Id {
                    value: "model-a".into(),
                },
            }]),
        },
        AgentNativeSessionCommand::List {
            cursor: Some(String::new()),
            archived: Some(AgentNativeArchiveFilter::Include),
        },
        AgentNativeSessionCommand::Status {
            target: listed_target(),
        },
        AgentNativeSessionCommand::Options { target: None },
        AgentNativeSessionCommand::SetConfig {
            config_id: "toggle".into(),
            value: AgentNativeConfigValue::Boolean { value: true },
        },
        AgentNativeSessionCommand::SetTitle {
            target: listed_target(),
            title: "Stored title".into(),
        },
        AgentNativeSessionCommand::Fork {
            target: listed_target(),
            cursor_id: Some("announced-cursor".into()),
            config_options: Some(Vec::new()),
        },
        AgentNativeSessionCommand::Archive {
            target: listed_target(),
            archived: false,
        },
        AgentNativeSessionCommand::Delete {
            target: listed_target(),
        },
        AgentNativeSessionCommand::Close {
            target: AgentNativeSessionTarget::Current,
        },
        AgentNativeSessionCommand::Open {
            target: listed_target(),
            config_options: None,
        },
    ];
    for command in commands {
        let request = NativeSessionRequest {
            session_id: "talos-destination".into(),
            command,
        };
        let wire = serde_json::to_value(&request).unwrap();
        assert_eq!(
            serde_json::from_value::<NativeSessionRequest>(wire).unwrap(),
            request
        );
    }
}

#[test]
fn native_session_setup_distinguishes_omitted_overrides_from_an_explicit_empty_list() {
    let absent = AgentNativeSessionCommand::New {
        config_options: None,
    };
    let empty = AgentNativeSessionCommand::New {
        config_options: Some(Vec::new()),
    };
    assert_eq!(
        serde_json::to_value(absent).unwrap(),
        serde_json::json!({"type":"new", "configOptions":null})
    );
    assert_eq!(
        serde_json::to_value(empty).unwrap(),
        serde_json::json!({"type":"new", "configOptions":[]})
    );
}

#[test]
fn native_session_metadata_preserves_reported_roots_time_precision_and_unknown_archive_state() {
    let info = AgentNativeSessionInfo {
        session_id: "native-source".into(),
        cwd: "/workspace".into(),
        additional_directories: vec!["/first".into(), "/second".into()],
        title: None,
        updated_at: Some("2026-12-02T01:02:03.123456+08:00".into()),
        archived: None,
    };
    let wire = serde_json::to_value(&info).unwrap();
    assert_eq!(
        wire["additionalDirectories"],
        serde_json::json!(["/first", "/second"])
    );
    assert!(wire["archived"].is_null());
    assert_eq!(
        serde_json::from_value::<AgentNativeSessionInfo>(wire).unwrap(),
        info
    );
}

#[test]
fn native_session_results_preserve_grouped_boolean_and_unknown_configuration_metadata() {
    let config_options = vec![
        grouped_option(),
        AgentNativeConfigOption {
            config_id: "toggle".into(),
            name: "Toggle".into(),
            description: None,
            category: Some(AgentNativeConfigCategory::Unsupported {
                kind: "_vendor/toggle".into(),
            }),
            kind: AgentNativeConfigKind::Boolean {
                current_value: false,
            },
        },
        AgentNativeConfigOption {
            config_id: "future".into(),
            name: "Future".into(),
            description: None,
            category: None,
            kind: AgentNativeConfigKind::Unsupported {
                kind: "_vendor/slider".into(),
            },
        },
    ];
    let result = AgentNativeSessionResult::Configured { config_options };
    let wire = serde_json::to_value(&result).unwrap();
    assert_eq!(
        serde_json::from_value::<AgentNativeSessionResult>(wire).unwrap(),
        result
    );
}

#[test]
fn native_session_status_is_a_snapshot_with_lossless_usage_and_background_presence() {
    let result = AgentNativeSessionResult::Status {
        status: AgentNativeSessionStatus::Open,
        state: Some(AgentNativeSessionState::Idle {
            stop_reason: Some(Box::new(AgentNativeStopReason::Cancelled)),
            usage: Some(AgentExternalTokenUsage {
                total_tokens: Some(u64::MAX),
                ..Default::default()
            }),
            background: Some(vec![AgentBackgroundWork::Child {
                session_id: "child".into(),
            }]),
        }),
    };
    let wire = serde_json::to_value(&result).unwrap();
    assert_eq!(wire["state"]["usage"]["totalTokens"], u64::MAX.to_string());
    assert_eq!(
        serde_json::from_value::<AgentNativeSessionResult>(wire).unwrap(),
        result
    );
}

#[test]
fn native_session_commands_and_config_values_reject_untyped_extensions() {
    for wire in [
        serde_json::json!({"type":"reset"}),
        serde_json::json!({"type":"open", "target":{"type":"current"}, "configOptions":null, "cursorId":"made-up"}),
        serde_json::json!({"type":"list", "cursor":null, "archived":null, "cwd":"/untrusted"}),
    ] {
        assert!(serde_json::from_value::<AgentNativeSessionCommand>(wire).is_err());
    }
    assert!(serde_json::from_value::<AgentNativeConfigValue>(
        serde_json::json!({"type":"id", "value":true})
    )
    .is_err());
    assert!(serde_json::from_value::<AgentNativeConfigValue>(
        serde_json::json!({"type":"_arbitrary", "value":{"secret":true}})
    )
    .is_err());
}

#[test]
fn native_session_typescript_preserves_the_camel_case_tagged_wire_contract() {
    let command = AgentNativeSessionCommand::decl();
    for field in ["configOptions", "configId", "cursorId"] {
        assert!(command.contains(field));
    }
    assert!(AgentNativeSessionTarget::decl().contains("pageCursor"));
    assert!(AgentNativeConfigKind::decl().contains("currentValue"));
    assert!(AgentNativeSessionResult::decl().contains("availableCommands"));
    assert!(AgentNativeConfigChoices::decl().contains("\"type\": \"grouped\""));
}

#[test]
fn native_session_provider_auth_and_cursor_results_keep_all_known_business_fields() {
    let results = vec![
        AgentNativeSessionResult::Providers {
            providers: vec![AgentNativeProviderInfo {
                provider_id: "main".into(),
                supported: vec![AgentNativeLlmProtocol::OpenAi],
                required: true,
                current: Some(AgentNativeProviderConfig {
                    api_type: AgentNativeLlmProtocol::OpenAi,
                    base_url: "https://example.invalid".into(),
                }),
            }],
        },
        AgentNativeSessionResult::AuthStatus {
            state: AgentNativeAuthState::Unknown,
            accounts: vec![AgentNativeAuthAccount {
                label: "Fixture account".into(),
                description: Some("Display only".into()),
                active: None,
                name: Some("Example".into()),
                email: Some("fixture@example.invalid".into()),
                organization: Some("Fixture".into()),
            }],
        },
        AgentNativeSessionResult::Cursors {
            cursors: vec![AgentNativeCursor {
                cursor_id: "opaque".into(),
                anchor: AgentNativeCursorAnchor::Compaction {
                    compaction_id: "compaction".into(),
                    position: AgentNativeCursorPosition::After,
                },
                capabilities: AgentNativeCursorCapabilities { fork: true },
            }],
        },
    ];
    for result in results {
        let wire = serde_json::to_value(&result).unwrap();
        assert_eq!(
            serde_json::from_value::<AgentNativeSessionResult>(wire).unwrap(),
            result
        );
    }
}
