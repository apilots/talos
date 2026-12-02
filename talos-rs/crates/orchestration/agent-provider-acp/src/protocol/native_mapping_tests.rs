use super::*;

fn option() -> acp::SessionConfigOption {
    serde_json::from_value(serde_json::json!({
        "configId":"opaque-selector", "name":"Vendor setting", "category":"_vendor/custom", "description":"Preserve me", "type":"select", "currentValue":"exact-a",
        "options":[{"groupId":"group", "name":"Group", "options":[{"value":"exact-a", "name":"First", "description":"Choice A"}, {"value":"exact-b", "name":"Second"}]}]
    })).unwrap()
}

#[test]
fn native_mapping_preserves_grouped_configuration_and_ignores_category_for_correctness() {
    let option = option();
    validate_config(
        std::slice::from_ref(&option),
        "opaque-selector",
        &AgentNativeConfigValue::Id {
            value: "exact-b".into(),
        },
    )
    .unwrap();
    let mapped = config_options(&[option]);
    assert_eq!(
        mapped,
        vec![AgentNativeConfigOption {
            config_id: "opaque-selector".into(),
            name: "Vendor setting".into(),
            description: Some("Preserve me".into()),
            category: Some(AgentNativeConfigCategory::Unsupported {
                kind: "_vendor/custom".into()
            }),
            kind: AgentNativeConfigKind::Select {
                current_value: "exact-a".into(),
                options: AgentNativeConfigChoices::Grouped(vec![AgentNativeConfigGroup {
                    group_id: "group".into(),
                    name: "Group".into(),
                    options: vec![
                        AgentNativeConfigChoice {
                            value: "exact-a".into(),
                            name: "First".into(),
                            description: Some("Choice A".into())
                        },
                        AgentNativeConfigChoice {
                            value: "exact-b".into(),
                            name: "Second".into(),
                            description: None
                        },
                    ],
                }])
            },
        }]
    );
}

#[test]
fn native_mapping_rejects_guessed_ids_value_aliases_and_mismatched_shapes() {
    let options = [option()];
    for (id, value) in [
        (
            "model",
            AgentNativeConfigValue::Id {
                value: "exact-a".into(),
            },
        ),
        (
            "opaque-selector",
            AgentNativeConfigValue::Id {
                value: "First".into(),
            },
        ),
        (
            "opaque-selector",
            AgentNativeConfigValue::Boolean { value: true },
        ),
    ] {
        assert!(validate_config(&options, id, &value)
            .unwrap_err()
            .is_code(ErrorCode::InvalidRequest));
    }
    let boolean: acp::SessionConfigOption = serde_json::from_value(
        serde_json::json!({"configId":"flag","name":"Flag","type":"boolean","currentValue":false}),
    )
    .unwrap();
    validate_config(
        &[boolean],
        "flag",
        &AgentNativeConfigValue::Boolean { value: true },
    )
    .unwrap();
}

#[test]
fn native_mapping_setup_overrides_use_official_typed_values_in_request_order() {
    let mapped = init_values(&[
        AgentNativeInitialConfigOption {
            config_id: "opaque-selector".into(),
            value: AgentNativeConfigValue::Id {
                value: "exact-b".into(),
            },
        },
        AgentNativeInitialConfigOption {
            config_id: "flag".into(),
            value: AgentNativeConfigValue::Boolean { value: false },
        },
    ]);
    assert_eq!(
        serde_json::to_value(mapped).unwrap(),
        serde_json::json!([
            {"configId":"opaque-selector","type":"id","value":"exact-b"}, {"configId":"flag","type":"boolean","value":false}
        ])
    );
}

#[test]
fn native_mapping_commands_preserve_input_skills_and_unknown_type_labels() {
    let source: Vec<acp::AvailableCommand> = serde_json::from_value(serde_json::json!([
        {"type":"command","name":"review","description":"Review changes","input":{"type":"text","hint":"files"}},
        {"type":"skill","name":"research","description":"Research","path":"/skills/research/SKILL.md"},
        {"type":"_future","name":"future","description":"Future","_meta":{"private":"not public"}}
    ])).unwrap();
    assert_eq!(
        commands(&source),
        vec![
            AgentNativeAvailableCommand::Command {
                name: "review".into(),
                description: "Review changes".into(),
                input: Some(AgentNativeCommandInput::Text {
                    hint: "files".into()
                })
            },
            AgentNativeAvailableCommand::Skill {
                name: "research".into(),
                description: "Research".into(),
                path: Some("/skills/research/SKILL.md".into())
            },
            AgentNativeAvailableCommand::Unsupported {
                kind: "_future".into(),
                name: "future".into(),
                description: "Future".into()
            },
        ]
    );
}

#[test]
fn native_mapping_provider_routing_and_auth_account_fields_survive_without_secrets() {
    let source: Vec<acp::ProviderInfo> = serde_json::from_value(serde_json::json!([
        {"providerId":"main","supported":["anthropic","openai","_future"],"required":true,"current":{"apiType":"anthropic","baseUrl":"https://example.invalid"}},
        {"providerId":"optional","supported":["azure","vertex","bedrock"],"required":false,"current":null}
    ])).unwrap();
    assert_eq!(
        providers(&source)[0],
        AgentNativeProviderInfo {
            provider_id: "main".into(),
            supported: vec![
                AgentNativeLlmProtocol::Anthropic,
                AgentNativeLlmProtocol::OpenAi,
                AgentNativeLlmProtocol::Unsupported {
                    kind: "_future".into()
                }
            ],
            required: true,
            current: Some(AgentNativeProviderConfig {
                api_type: AgentNativeLlmProtocol::Anthropic,
                base_url: "https://example.invalid".into()
            }),
        }
    );
    let auth: acp::AuthStatusResponse = serde_json::from_value(serde_json::json!({"state":"authenticated","accounts":[{"label":"Example account","description":"Subscribed","active":false,"name":"Example","email":"mock@example.invalid","organization":"Mock org"}]})).unwrap();
    assert_eq!(
        auth_status(&auth),
        AgentNativeSessionResult::AuthStatus {
            state: AgentNativeAuthState::Authenticated,
            accounts: vec![AgentNativeAuthAccount {
                label: "Example account".into(),
                description: Some("Subscribed".into()),
                active: Some(false),
                name: Some("Example".into()),
                email: Some("mock@example.invalid".into()),
                organization: Some("Mock org".into())
            }]
        }
    );
}
