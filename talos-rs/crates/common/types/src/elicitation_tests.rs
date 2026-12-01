use super::*;

#[test]
fn external_form_integer_json_uses_lossless_decimal_strings() {
    let value = ExternalFormValue::Integer(9_007_199_254_740_993);
    assert_eq!(
        serde_json::to_value(value).unwrap(),
        serde_json::json!({"type":"integer","value":"9007199254740993"})
    );
}

#[test]
fn external_form_recursive_unknown_schema_is_not_a_renderable_control() {
    assert!(serde_json::from_value::<ExternalFormFieldKind>(
        serde_json::json!({"type":"object","properties":{}})
    )
    .is_err());
}

fn form(kind: ExternalFormFieldKind) -> ExternalFormParams {
    ExternalFormParams {
        message: "Choose settings".into(),
        title: None,
        description: None,
        scope: ExternalInteractionScope::Operation {
            operation_id: "operation-1".into(),
        },
        fields: vec![ExternalFormField {
            name: "setting".into(),
            title: None,
            description: None,
            required: true,
            kind,
        }],
    }
}

#[test]
fn external_form_requires_declared_required_fields() {
    assert!(form(ExternalFormFieldKind::Boolean { default: None })
        .validate_response(&ExternalFormResponse::Accept {
            content: BTreeMap::new()
        })
        .is_err());
}

#[test]
fn external_form_integer_bounds_preserve_large_exact_values() {
    let params = form(ExternalFormFieldKind::Integer {
        default: None,
        minimum: Some(9_007_199_254_740_993),
        maximum: None,
    });
    assert!(params
        .validate_response(&ExternalFormResponse::Accept {
            content: BTreeMap::from([(
                "setting".into(),
                ExternalFormValue::Integer(9_007_199_254_740_992)
            )])
        })
        .is_err());
}

#[test]
fn external_form_defaults_must_satisfy_declared_constraints() {
    assert!(form(ExternalFormFieldKind::Integer {
        default: Some(1),
        minimum: Some(2),
        maximum: None
    })
    .validate_schema()
    .is_err());
}

#[test]
fn external_form_rejects_unknown_fields_and_scalar_type_mismatches() {
    let params = form(ExternalFormFieldKind::Boolean { default: None });
    for content in [
        BTreeMap::from([("unknown".into(), ExternalFormValue::Boolean(true))]),
        BTreeMap::from([("setting".into(), ExternalFormValue::String("true".into()))]),
    ] {
        assert!(params
            .validate_response(&ExternalFormResponse::Accept { content })
            .is_err());
    }
}

#[test]
fn external_form_string_enum_length_and_format_are_all_enforced() {
    let kind = ExternalFormFieldKind::String {
        default: None,
        min_length: Some(3),
        max_length: Some(64),
        format: Some(ExternalStringFormat::Email),
        enum_values: Some(vec!["user@example.com".into()]),
        one_of: None,
    };
    for value in ["user@example.com", "other@example.com", "invalid"] {
        assert_eq!(
            kind.validate_value(&ExternalFormValue::String(value.into()))
                .is_ok(),
            value == "user@example.com"
        );
    }
}

#[test]
fn external_form_multi_select_rejects_duplicates_and_unadvertised_choices() {
    let kind = ExternalFormFieldKind::MultiSelect {
        default: None,
        min_items: Some(1),
        max_items: Some(2),
        options: vec![ExternalFormChoice {
            value: "one".into(),
            title: Some("One".into()),
            description: None,
        }],
    };
    for values in [vec![], vec!["one".into(), "one".into()], vec!["two".into()]] {
        assert!(kind
            .validate_value(&ExternalFormValue::MultiSelect(values))
            .is_err());
    }
}

#[test]
fn external_form_decline_and_cancel_do_not_require_fabricated_field_values() {
    let params = form(ExternalFormFieldKind::Boolean { default: None });
    for response in [
        ExternalFormResponse::Decline,
        ExternalFormResponse::Cancelled,
    ] {
        assert!(params.validate_response(&response).is_ok());
    }
}

#[test]
fn external_url_acceptance_is_distinct_from_external_completion() {
    let params = ExternalUrlParams {
        message: "Authenticate".into(),
        url: "https://example.com/auth".into(),
        elicitation_id: "elicitation-1".into(),
        scope: ExternalInteractionScope::Session {
            session_id: "vendor-session".into(),
            tool_call_id: Some("call-1".into()),
        },
    };
    assert!(params.validate().is_ok());
}

#[test]
fn external_form_rejects_combined_enum_and_one_of() {
    let params = form(ExternalFormFieldKind::String {
        default: None,
        min_length: None,
        max_length: None,
        format: None,
        enum_values: Some(vec!["one".into()]),
        one_of: Some(vec![ExternalFormChoice {
            value: "one".into(),
            title: None,
            description: None,
        }]),
    });
    assert!(params.validate_schema().is_err());
}
