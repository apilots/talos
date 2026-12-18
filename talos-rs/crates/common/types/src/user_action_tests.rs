use super::*;

#[test]
fn external_permission_accepts_only_the_original_option_identity_or_cancellation() {
    let params = UserActionParams::ExternalPermission(ExternalPermissionParams {
        title: "Run command".into(),
        description: None,
        subject: None,
        options: vec![ExternalPermissionOption {
            id: "native/allow-always:42".into(),
            label: "Allow for this Session".into(),
            kind: ExternalPermissionOptionKind::AllowAlways,
        }],
    });
    let response =
        UserActionResponse::ExternalPermission(ExternalPermissionResponse::SelectedOption {
            option_id: "native/allow-always:42".into(),
        });
    params.validate_response(&response).unwrap();
    assert_eq!(
        serde_json::to_value(&response).unwrap(),
        serde_json::json!({
            "type": "externalPermission", "response": { "type": "selectedOption", "optionId": "native/allow-always:42" }
        })
    );
    params
        .validate_response(&UserActionResponse::ExternalPermission(
            ExternalPermissionResponse::Cancelled,
        ))
        .unwrap();
    let error = params
        .validate_response(&UserActionResponse::ExternalPermission(
            ExternalPermissionResponse::SelectedOption {
                option_id: "allowAlways".into(),
            },
        ))
        .unwrap_err();
    assert_eq!(error.error_code(), talos_error::ErrorCode::InvalidRequest);
    assert!(params
        .validate_response(&UserActionResponse::Question(
            QuestionAnswer::SelectedOption {
                option_id: "native/allow-always:42".into(),
            }
        ))
        .is_err());
}

#[test]
fn user_form_number_rejects_non_finite_normalizes_negative_zero_and_roundtrips_json() {
    assert!(UserFormNumber::new(f64::NAN).is_err());
    assert!(UserFormNumber::new(f64::INFINITY).is_err());
    assert!(UserFormNumber::new(f64::NEG_INFINITY).is_err());
    let neg_zero = UserFormNumber::new(-0.0).unwrap();
    let pos_zero = UserFormNumber::new(0.0).unwrap();
    assert_eq!(neg_zero, pos_zero);
    assert!(neg_zero.get().is_sign_positive());
    assert_eq!(
        serde_json::to_value(neg_zero).unwrap(),
        serde_json::json!(0.0)
    );
    let parsed: UserFormNumber = serde_json::from_value(serde_json::json!(-0.0)).unwrap();
    assert!(parsed.get().is_sign_positive());
}

fn sample_form_params() -> UserFormParams {
    UserFormParams {
        title: "Deploy Config".into(),
        description: Some("Configure deployment options".into()),
        fields: vec![
            UserFormField {
                name: "email".into(),
                label: "Contact Email".into(),
                description: None,
                required: true,
                kind: UserFormFieldKind::Text {
                    min_length: Some(5),
                    max_length: Some(64),
                    format: Some(UserFormTextFormat::Email),
                    default: None,
                },
            },
            UserFormField {
                name: "homepage".into(),
                label: "Homepage".into(),
                description: None,
                required: false,
                kind: UserFormFieldKind::Text {
                    min_length: None,
                    max_length: None,
                    format: Some(UserFormTextFormat::Uri),
                    default: None,
                },
            },
            UserFormField {
                name: "releaseDate".into(),
                label: "Release Date".into(),
                description: None,
                required: false,
                kind: UserFormFieldKind::Text {
                    min_length: None,
                    max_length: None,
                    format: Some(UserFormTextFormat::Date),
                    default: None,
                },
            },
            UserFormField {
                name: "windowStart".into(),
                label: "Window Start".into(),
                description: None,
                required: false,
                kind: UserFormFieldKind::Text {
                    min_length: None,
                    max_length: None,
                    format: Some(UserFormTextFormat::DateTime),
                    default: None,
                },
            },
            UserFormField {
                name: "env".into(),
                label: "Environment".into(),
                description: None,
                required: true,
                kind: UserFormFieldKind::SingleSelect {
                    options: vec![
                        UserFormOption {
                            id: "staging".into(),
                            label: "Staging".into(),
                            description: None,
                        },
                        UserFormOption {
                            id: "prod".into(),
                            label: "Production".into(),
                            description: Some("Customer traffic".into()),
                        },
                    ],
                    default: Some("staging".into()),
                },
            },
            UserFormField {
                name: "regions".into(),
                label: "Regions".into(),
                description: None,
                required: true,
                kind: UserFormFieldKind::MultiSelect {
                    options: vec![
                        UserFormOption {
                            id: "us".into(),
                            label: "US".into(),
                            description: None,
                        },
                        UserFormOption {
                            id: "eu".into(),
                            label: "EU".into(),
                            description: None,
                        },
                        UserFormOption {
                            id: "ap".into(),
                            label: "AP".into(),
                            description: None,
                        },
                    ],
                    min_items: Some(1),
                    max_items: Some(2),
                    default: Some(vec!["us".into()]),
                },
            },
            UserFormField {
                name: "dryRun".into(),
                label: "Dry Run".into(),
                description: None,
                required: true,
                kind: UserFormFieldKind::Boolean {
                    default: Some(true),
                },
            },
            UserFormField {
                name: "replicas".into(),
                label: "Replicas".into(),
                description: None,
                required: true,
                kind: UserFormFieldKind::Number {
                    integer: true,
                    minimum: Some(UserFormNumber::new(1.0).unwrap()),
                    maximum: Some(UserFormNumber::new(10.0).unwrap()),
                    default: Some(UserFormNumber::new(2.0).unwrap()),
                },
            },
        ],
    }
}

#[test]
fn form_validation_accepts_valid_submission_and_cancellation_and_rejects_violations() {
    let form = sample_form_params();
    form.validate().unwrap();
    let params = UserActionParams::Form(form.clone());

    let valid_values = std::collections::BTreeMap::from([
        (
            "email".into(),
            UserFormValue::Text("ops@example.com".into()),
        ),
        (
            "homepage".into(),
            UserFormValue::Text("https://example.com/app".into()),
        ),
        (
            "releaseDate".into(),
            UserFormValue::Text("2024-02-29".into()),
        ),
        (
            "windowStart".into(),
            UserFormValue::Text("2026-01-15T10:30:00Z".into()),
        ),
        ("env".into(), UserFormValue::Single("prod".into())),
        (
            "regions".into(),
            UserFormValue::Multi(vec!["us".into(), "eu".into()]),
        ),
        ("dryRun".into(), UserFormValue::Boolean(false)),
        (
            "replicas".into(),
            UserFormValue::Number(UserFormNumber::new(3.0).unwrap()),
        ),
    ]);
    let valid_response = UserActionResponse::Form(UserFormResponse::Submitted {
        values: valid_values.clone(),
    });
    params.validate_response(&valid_response).unwrap();
    params
        .validate_response(&UserActionResponse::Form(UserFormResponse::Cancelled))
        .unwrap();

    // Optional fields omitted should also pass
    let mut minimal = valid_values.clone();
    minimal.remove("homepage");
    minimal.remove("releaseDate");
    minimal.remove("windowStart");
    params
        .validate_response(&UserActionResponse::Form(UserFormResponse::Submitted {
            values: minimal,
        }))
        .unwrap();

    // Reject unknown field
    let mut bad = valid_values.clone();
    bad.insert("extra".into(), UserFormValue::Boolean(true));
    assert!(params
        .validate_response(&UserActionResponse::Form(UserFormResponse::Submitted {
            values: bad,
        }))
        .is_err());

    // Reject missing required field
    let mut bad = valid_values.clone();
    bad.remove("email");
    assert!(params
        .validate_response(&UserActionResponse::Form(UserFormResponse::Submitted {
            values: bad,
        }))
        .is_err());

    // Reject type mismatch
    let mut bad = valid_values.clone();
    bad.insert("dryRun".into(), UserFormValue::Text("yes".into()));
    assert!(params
        .validate_response(&UserActionResponse::Form(UserFormResponse::Submitted {
            values: bad,
        }))
        .is_err());

    // Reject invalid text formats and length
    for (field, text) in [
        ("email", "bad"),
        ("email", "not-an-email"),
        ("homepage", "not a uri"),
        ("releaseDate", "2026-02-29"),
        ("releaseDate", "2026-01-🚀"),
        ("windowStart", "2026-01-15 10:30:00"),
        ("windowStart", "2026-01-15T1🚀23456"),
        ("windowStart", "2026-01-15T10:30:00🚀"),
    ] {
        let mut bad = valid_values.clone();
        bad.insert(field.into(), UserFormValue::Text(text.into()));
        assert!(
            params
                .validate_response(&UserActionResponse::Form(UserFormResponse::Submitted {
                    values: bad,
                }))
                .is_err(),
            "expected {field}={text} to fail validation"
        );
    }

    // Reject invalid single select
    let mut bad = valid_values.clone();
    bad.insert("env".into(), UserFormValue::Single("dev".into()));
    assert!(params
        .validate_response(&UserActionResponse::Form(UserFormResponse::Submitted {
            values: bad,
        }))
        .is_err());

    // Reject multi select invalid option, duplicates, min/max violations
    for selection in [
        vec!["mars".to_string()],
        vec!["us".to_string(), "us".to_string()],
        vec![],
        vec!["us".to_string(), "eu".to_string(), "ap".to_string()],
    ] {
        let mut bad = valid_values.clone();
        bad.insert("regions".into(), UserFormValue::Multi(selection));
        assert!(params
            .validate_response(&UserActionResponse::Form(UserFormResponse::Submitted {
                values: bad,
            }))
            .is_err());
    }

    // Reject non-integer and out-of-range numbers
    for n in [2.5, 0.0, 11.0] {
        let mut bad = valid_values.clone();
        bad.insert(
            "replicas".into(),
            UserFormValue::Number(UserFormNumber::new(n).unwrap()),
        );
        assert!(params
            .validate_response(&UserActionResponse::Form(UserFormResponse::Submitted {
                values: bad,
            }))
            .is_err());
    }
}

#[test]
fn form_definition_validation_rejects_unsatisfiable_or_empty_schemas() {
    let mut empty = sample_form_params();
    empty.fields.clear();
    assert!(empty.validate().is_err());

    let mut bad_int_bounds = sample_form_params();
    bad_int_bounds.fields = vec![UserFormField {
        name: "n".into(),
        label: "N".into(),
        description: None,
        required: true,
        kind: UserFormFieldKind::Number {
            integer: true,
            minimum: Some(UserFormNumber::new(1.2).unwrap()),
            maximum: Some(UserFormNumber::new(1.8).unwrap()),
            default: None,
        },
    }];
    assert!(bad_int_bounds.validate().is_err());

    let mut required_zero_max = sample_form_params();
    required_zero_max.fields = vec![UserFormField {
        name: "tags".into(),
        label: "Tags".into(),
        description: None,
        required: true,
        kind: UserFormFieldKind::MultiSelect {
            options: vec![UserFormOption {
                id: "a".into(),
                label: "A".into(),
                description: None,
            }],
            min_items: None,
            max_items: Some(0),
            default: None,
        },
    }];
    assert!(required_zero_max.validate().is_err());

    let mut unsafe_bounds = sample_form_params();
    unsafe_bounds.fields = vec![UserFormField {
        name: "big".into(),
        label: "Big".into(),
        description: None,
        required: true,
        kind: UserFormFieldKind::Number {
            integer: true,
            minimum: None,
            maximum: Some(UserFormNumber::new((1_i64 << 53) as f64).unwrap()),
            default: None,
        },
    }];
    assert!(unsafe_bounds.validate().is_err());
}

#[test]
fn form_validation_enforces_safe_integers_and_calendar_dates() {
    let params = UserFormParams {
        title: "Strict Checks".into(),
        description: None,
        fields: vec![
            UserFormField {
                name: "count".into(),
                label: "Count".into(),
                description: None,
                required: true,
                kind: UserFormFieldKind::Number {
                    integer: true,
                    minimum: None,
                    maximum: None,
                    default: None,
                },
            },
            UserFormField {
                name: "day".into(),
                label: "Day".into(),
                description: None,
                required: true,
                kind: UserFormFieldKind::Text {
                    min_length: None,
                    max_length: None,
                    format: Some(UserFormTextFormat::Date),
                    default: None,
                },
            },
            UserFormField {
                name: "ts".into(),
                label: "Timestamp".into(),
                description: None,
                required: true,
                kind: UserFormFieldKind::Text {
                    min_length: None,
                    max_length: None,
                    format: Some(UserFormTextFormat::DateTime),
                    default: None,
                },
            },
        ],
    };

    let mut valid = std::collections::BTreeMap::new();
    valid.insert(
        "count".into(),
        UserFormValue::Number(UserFormNumber::new(MAX_SAFE_FORM_INTEGER as f64).unwrap()),
    );
    valid.insert("day".into(), UserFormValue::Text("2024-02-29".into()));
    valid.insert(
        "ts".into(),
        UserFormValue::Text("2024-02-29t12:34:56.789+08:00".into()),
    );
    assert!(params
        .validate_response(&UserFormResponse::Submitted {
            values: valid.clone(),
        })
        .is_ok());

    for unsafe_int in [(1_i64 << 53) as f64, -((1_i64 << 53) as f64)] {
        let mut bad = valid.clone();
        bad.insert(
            "count".into(),
            UserFormValue::Number(UserFormNumber::new(unsafe_int).unwrap()),
        );
        assert!(params
            .validate_response(&UserFormResponse::Submitted { values: bad })
            .is_err());
    }

    for bad_date in ["2025-02-29", "2024-2-29", "+2024-02-29"] {
        let mut bad = valid.clone();
        bad.insert("day".into(), UserFormValue::Text(bad_date.into()));
        assert!(params
            .validate_response(&UserFormResponse::Submitted { values: bad })
            .is_err());
    }

    for bad_ts in [
        "2025-02-29T25:61:00Z",
        "2024-02-29T12:34:56.Z",
        "2024-02-29 12:34:56Z",
    ] {
        let mut bad = valid.clone();
        bad.insert("ts".into(), UserFormValue::Text(bad_ts.into()));
        assert!(params
            .validate_response(&UserFormResponse::Submitted { values: bad })
            .is_err());
    }
}
