use super::*;
use talos_types::ModelRef;

fn selection(model: &str, effort: Option<ReasoningEffort>) -> ModelSelection {
    ModelSelection::new(
        ModelRef {
            provider: "fixture".into(),
            id: model.into(),
        },
        effort,
    )
}

#[test]
fn model_and_reasoning_use_advertised_typed_values_without_encoding_selectors() {
    let session = schema::SessionId::new("native-1");
    let options = vec![
        schema::SessionConfigOption::select(
            "native-model",
            "Model",
            "opaque-small",
            vec![schema::SessionConfigSelectGroup::new(
                "fixture",
                "Models",
                vec![
                    schema::SessionConfigSelectOption::new("opaque-small", "Small"),
                    schema::SessionConfigSelectOption::new("opaque-large", "Large"),
                ],
            )],
        )
        .category(SessionConfigOptionCategory::Model),
        schema::SessionConfigOption::select(
            "native-reasoning",
            "Reasoning",
            "medium",
            vec![
                schema::SessionConfigSelectOption::new("medium", "Medium"),
                schema::SessionConfigSelectOption::new("high", "High"),
            ],
        )
        .category(SessionConfigOptionCategory::ThoughtLevel),
    ];
    let selection = selection("opaque-large", Some(ReasoningEffort::High));
    assert_eq!(
        model_request(&session, &options, &selection).unwrap(),
        Some(schema::SetSessionConfigOptionRequest::new(
            session.clone(),
            "native-model",
            schema::SessionConfigOptionValue::Id {
                value: "opaque-large".into()
            },
        ))
    );
    assert_eq!(
        reasoning_request(&session, &options, &selection).unwrap(),
        Some(schema::SetSessionConfigOptionRequest::new(
            session,
            "native-reasoning",
            schema::SessionConfigOptionValue::Id {
                value: "high".into()
            },
        ))
    );
}

#[test]
fn missing_or_ambiguous_model_selection_is_explicit_and_selected_value_needs_no_mutation() {
    let session = schema::SessionId::new("native-1");
    let option = schema::SessionConfigOption::select(
        "model",
        "Model",
        "opaque",
        vec![schema::SessionConfigSelectOption::new("opaque", "Default")],
    )
    .category(SessionConfigOptionCategory::Model);
    assert!(model_request(&session, &[], &selection("opaque", None))
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
    assert_eq!(
        model_request(
            &session,
            std::slice::from_ref(&option),
            &selection("opaque", None)
        )
        .unwrap(),
        None
    );
    assert!(model_request(
        &session,
        &[option.clone(), option],
        &selection("opaque", None)
    )
    .unwrap_err()
    .is_code(ErrorCode::InvalidRequest));
}
