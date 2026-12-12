use super::*;
use talos_types::ModelRef;

fn selection(model: &str) -> ModelSelection {
    ModelSelection {
        model_ref: ModelRef {
            provider: "fixture".into(),
            id: model.into(),
        },
        reasoning_effort: None,
        agent_options: Some(Default::default()),
    }
}

fn model_option() -> schema::SessionConfigOption {
    schema::SessionConfigOption::select(
        "native-model",
        "Model",
        "opaque-small",
        vec![schema::SessionConfigSelectGroup::new(
            "fixture",
            "Models",
            vec![
                schema::SessionConfigSelectOption::new("opaque-small", "Small"),
                schema::SessionConfigSelectOption::new("opaque-large", "Large")
                    .description("Larger context".to_owned()),
            ],
        )],
    )
    .category(Category::Model)
    .description("Active model".to_owned())
}

#[test]
fn projection_preserves_native_labels_groups_and_current_values() {
    let options = [
        model_option(),
        schema::SessionConfigOption::boolean("toggle", "Fast", true)
            .category(Category::Other("_vendor".into())),
    ];
    assert_eq!(
        project(&options).unwrap(),
        vec![
            AgentConfigOption {
                id: "native-model".into(),
                name: "Model".into(),
                description: Some("Active model".into()),
                category: Some("model".into()),
                current: AgentConfigValue::Id("opaque-small".into()),
                choices: vec![
                    AgentConfigChoice {
                        value: "opaque-small".into(),
                        name: "Small".into(),
                        description: None,
                        group: Some("Models".into()),
                        group_id: Some("fixture".into()),
                    },
                    AgentConfigChoice {
                        value: "opaque-large".into(),
                        name: "Large".into(),
                        description: Some("Larger context".into()),
                        group: Some("Models".into()),
                        group_id: Some("fixture".into()),
                    },
                ],
            },
            AgentConfigOption {
                id: "toggle".into(),
                name: "Fast".into(),
                description: None,
                category: Some("_vendor".into()),
                current: AgentConfigValue::Boolean(true),
                choices: vec![],
            },
        ]
    );
}

#[test]
fn explicit_model_uses_only_the_unique_advertised_model_selector() {
    let session = schema::SessionId::new("native-1");
    let options = [model_option()];
    assert_eq!(model_request(&session, &[], &selection("")).unwrap(), None);
    assert_eq!(
        model_request(&session, &options, &selection("opaque-small")).unwrap(),
        None
    );
    assert_eq!(
        model_request(&session, &options, &selection("opaque-large")).unwrap(),
        Some(schema::SetSessionConfigOptionRequest::new(
            session.clone(),
            "native-model",
            schema::SessionConfigOptionValue::Id {
                value: "opaque-large".into()
            },
        ))
    );
    let mut second = model_option();
    second.config_id = "second".into();
    for invalid in [vec![], vec![model_option(), second]] {
        assert!(
            model_request(&session, &invalid, &selection("opaque-large"))
                .unwrap_err()
                .is_code(ErrorCode::InvalidRequest)
        );
    }
    assert!(option_request(
        &session,
        &options,
        "native-model",
        &AgentConfigValue::Id("opaque-large".into())
    )
    .is_err());
}

#[test]
fn native_thought_level_uses_opaque_ids_from_the_latest_snapshot() {
    let session = schema::SessionId::new("native-1");
    let option = |id: &str| {
        schema::SessionConfigOption::select(
            "effort",
            "Thinking",
            "r0",
            vec![
                schema::SessionConfigSelectOption::new("r0", "Default"),
                schema::SessionConfigSelectOption::new(id, "High"),
            ],
        )
        .category(Category::ThoughtLevel)
    };
    let value = AgentConfigValue::Id("r7".into());
    assert!(option_request(&session, &[option("r4")], "effort", &value).is_err());
    assert_eq!(
        option_request(&session, &[option("r7")], "effort", &value).unwrap(),
        Some(schema::SetSessionConfigOptionRequest::new(
            session,
            "effort",
            schema::SessionConfigOptionValue::Id { value: "r7".into() },
        ))
    );
}

#[test]
fn boolean_changes_require_a_unique_id_and_a_typed_value() {
    let session = schema::SessionId::new("native-1");
    let option = schema::SessionConfigOption::boolean("fast", "Fast", false);
    let options = std::slice::from_ref(&option);
    let enabled = AgentConfigValue::Boolean(true);
    assert_eq!(
        option_request(&session, options, "fast", &enabled).unwrap(),
        Some(schema::SetSessionConfigOptionRequest::new(
            session.clone(),
            "fast",
            schema::SessionConfigOptionValue::Boolean { value: true },
        ))
    );
    assert_eq!(
        option_request(&session, options, "fast", &AgentConfigValue::Boolean(false)).unwrap(),
        None
    );
    assert!(option_request(
        &session,
        options,
        "fast",
        &AgentConfigValue::Id("true".into())
    )
    .is_err());
    assert!(option_request(&session, &[option.clone(), option], "fast", &enabled).is_err());
}
