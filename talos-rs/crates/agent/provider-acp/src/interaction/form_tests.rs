use std::collections::BTreeMap;

use super::*;
use talos_types::QuestionAnswer;

fn v2_form_request(
    message: &str,
    schema: schema::ElicitationSchema,
) -> schema::CreateElicitationRequest {
    schema::CreateElicitationRequest::new(
        schema::ElicitationFormMode::new(schema::ElicitationSessionScope::new("s-1"), schema),
        message,
    )
}

#[test]
fn stage_1a_maps_one_question_plus_custom_answer_to_question() {
    let schema = schema::ElicitationSchema::new()
        .title("Deployment target")
        .property(
            "answer",
            schema::StringPropertySchema::new()
                .title("Target")
                .description("Pick a deployment environment")
                .one_of(vec![
                    schema::EnumOption::new("staging", "Staging").description("Pre-prod"),
                    schema::EnumOption::new("prod", "Production"),
                ]),
            false,
        )
        .property(
            "custom_answer",
            schema::StringPropertySchema::new().title("Other"),
            false,
        );
    let parsed = from_v2(&v2_form_request("Where should we deploy?", schema)).unwrap();
    let FormInteraction::Question { params, .. } = &parsed else {
        panic!("expected Stage 1A Question mapping");
    };
    assert_eq!(params.header, "Target");
    assert_eq!(params.options.len(), 2);
    assert_eq!(params.options[0].id, "staging");

    let selected = parsed
        .build_response(&UserActionResponse::Question(
            QuestionAnswer::SelectedOption {
                option_id: "staging".into(),
            },
        ))
        .unwrap();
    let schema::ElicitationAction::Accept(accept) = selected.action else {
        panic!("expected Accept");
    };
    assert_eq!(
        accept.content.unwrap().get("answer"),
        Some(&schema::ElicitationContentValue::String("staging".into()))
    );

    let free_form = parsed
        .build_response(&UserActionResponse::Question(QuestionAnswer::FreeForm {
            text: "canary-eu".into(),
        }))
        .unwrap();
    let schema::ElicitationAction::Accept(accept) = free_form.action else {
        panic!("expected Accept");
    };
    assert_eq!(
        accept.content.unwrap().get("custom_answer"),
        Some(&schema::ElicitationContentValue::String("canary-eu".into()))
    );
}

#[test]
fn non_custom_two_field_choice_and_text_routes_to_form() {
    let schema = schema::ElicitationSchema::new()
        .property(
            "env",
            schema::StringPropertySchema::new()
                .title("Environment")
                .enum_values(vec!["dev".into(), "prod".into()]),
            false,
        )
        .property(
            "reason",
            schema::StringPropertySchema::new().title("Release notes"),
            false,
        );
    let parsed = from_v2(&v2_form_request("Provide deploy info", schema)).unwrap();
    assert!(matches!(parsed, FormInteraction::Form { .. }));
}

#[test]
fn stage_1b_maps_all_five_property_kinds_clamps_bounds_and_maps_other_format() {
    let schema = schema::ElicitationSchema::new()
        .title("Full form")
        .description("Complete all fields")
        .property(
            "handle",
            schema::StringPropertySchema::new()
                .title("Handle")
                .min_length(2)
                .max_length(32)
                .format(schema::StringFormat::Other("slug".into()))
                .default_value("talos"),
            true,
        )
        .property(
            "ratio",
            schema::NumberPropertySchema::new()
                .minimum(0.0)
                .maximum(1.5)
                .default_value(0.5),
            false,
        )
        .property(
            "count",
            schema::IntegerPropertySchema::new()
                .minimum(1)
                .maximum(10)
                .default_value(3),
            true,
        )
        .property(
            "agree",
            schema::BooleanPropertySchema::new().default_value(true),
            true,
        )
        .property(
            "tags",
            schema::MultiSelectPropertySchema::titled(vec![
                schema::EnumOption::new("fast", "Fast"),
                schema::EnumOption::new("safe", "Safe"),
            ])
            .min_items(1)
            .max_items(u64::MAX),
            true,
        );
    let parsed = from_v2(&v2_form_request("Fill details", schema)).unwrap();
    let FormInteraction::Form { params } = &parsed else {
        panic!("expected Stage 1B Form");
    };
    assert_eq!(params.title, "Full form");
    assert_eq!(
        params.description.as_deref(),
        Some("Fill details\nComplete all fields")
    );
    assert_eq!(params.fields.len(), 5);
    assert!(matches!(
        &params.fields[0].kind,
        UserFormFieldKind::Text {
            format: Some(UserFormTextFormat::Plain),
            min_length: Some(2),
            max_length: Some(32),
            ..
        }
    ));
    assert!(matches!(
        &params.fields[4].kind,
        UserFormFieldKind::MultiSelect {
            min_items: Some(1),
            max_items: Some(u32::MAX),
            ..
        }
    ));

    let mut values = BTreeMap::new();
    values.insert("handle".into(), UserFormValue::Text("alpha".into()));
    values.insert(
        "ratio".into(),
        UserFormValue::Number(UserFormNumber::new(0.75).unwrap()),
    );
    values.insert(
        "count".into(),
        UserFormValue::Number(UserFormNumber::new(4.0).unwrap()),
    );
    values.insert("agree".into(), UserFormValue::Boolean(true));
    values.insert("tags".into(), UserFormValue::Multi(vec!["fast".into()]));

    let accepted = parsed
        .build_response(&UserActionResponse::Form(UserFormResponse::Submitted {
            values,
        }))
        .unwrap();
    let schema::ElicitationAction::Accept(accept) = accepted.action else {
        panic!("expected Accept");
    };
    let content = accept.content.unwrap();
    assert_eq!(
        content.get("count"),
        Some(&schema::ElicitationContentValue::Integer(4))
    );
    assert_eq!(
        content.get("tags"),
        Some(&schema::ElicitationContentValue::StringArray(vec![
            "fast".into()
        ]))
    );

    let cancelled = parsed
        .build_response(&UserActionResponse::Form(UserFormResponse::Cancelled))
        .unwrap();
    assert!(matches!(
        cancelled.action,
        schema::ElicitationAction::Cancel
    ));
}

#[test]
fn rejects_url_mode_and_unsupported_other_schemas_with_invalid_params() {
    let url_req = schema::CreateElicitationRequest::new(
        schema::ElicitationUrlMode::new(
            schema::ElicitationSessionScope::new("s-1"),
            "elicit-1",
            "https://example.com",
        ),
        "Open browser",
    );
    assert_eq!(
        from_v2(&url_req).unwrap_err().code,
        Error::invalid_params().code
    );

    let other_prop = schema::ElicitationSchema::new().property(
        "custom_widget",
        schema::ElicitationPropertySchema::Other(schema::OtherElicitationPropertySchema::new(
            "_widget",
            Default::default(),
        )),
        false,
    );
    assert_eq!(
        from_v2(&v2_form_request("Widget", other_prop))
            .unwrap_err()
            .code,
        Error::invalid_params().code
    );

    let mut ms = schema::MultiSelectPropertySchema::new(vec!["a".into()]);
    ms.items = schema::MultiSelectItems::Other(schema::OtherMultiSelectItems::new(
        "_object",
        Default::default(),
    ));
    let other_items = schema::ElicitationSchema::new().property("items", ms, false);
    assert_eq!(
        from_v2(&v2_form_request("Items", other_items))
            .unwrap_err()
            .code,
        Error::invalid_params().code
    );

    let bad_min = schema::ElicitationSchema::new().property(
        "items",
        schema::MultiSelectPropertySchema::new(vec!["a".into()]).min_items(u64::MAX),
        false,
    );
    assert_eq!(
        from_v2(&v2_form_request("Bad bounds", bad_min))
            .unwrap_err()
            .code,
        Error::invalid_params().code
    );
}

#[test]
fn narrows_custom_answer_titles_and_rejects_unsafe_integer_schema_bounds() {
    let other_reqs = schema::ElicitationSchema::new()
        .property(
            "region",
            schema::StringPropertySchema::new()
                .title("Region")
                .enum_values(vec!["us-east".into(), "eu-west".into()]),
            false,
        )
        .property(
            "notes",
            schema::StringPropertySchema::new().title("Other requirements"),
            false,
        );
    let parsed = from_v2(&v2_form_request("Provide deployment details", other_reqs)).unwrap();
    let FormInteraction::Form { params } = &parsed else {
        panic!("expected Form rather than collapsing 'Other requirements' into Question");
    };
    assert_eq!(params.fields.len(), 2);

    let big_max = schema::ElicitationSchema::new().property(
        "limit",
        schema::IntegerPropertySchema::new().maximum(i64::MAX),
        true,
    );
    assert_eq!(
        from_v2(&v2_form_request("Unsafe integer max", big_max))
            .unwrap_err()
            .code,
        Error::invalid_params().code
    );

    let big_default = schema::ElicitationSchema::new().property(
        "limit",
        schema::IntegerPropertySchema::new().default_value(9_007_199_254_740_993),
        true,
    );
    assert_eq!(
        from_v2(&v2_form_request("Unsafe integer default", big_default))
            .unwrap_err()
            .code,
        Error::invalid_params().code
    );

    let safe_max = schema::ElicitationSchema::new().property(
        "limit",
        schema::IntegerPropertySchema::new().default_value(talos_types::MAX_SAFE_FORM_INTEGER),
        true,
    );
    let safe_parsed = from_v2(&v2_form_request("Safe max integer", safe_max)).unwrap();
    let mut values = BTreeMap::new();
    values.insert(
        "limit".into(),
        UserFormValue::Number(
            UserFormNumber::new(talos_types::MAX_SAFE_FORM_INTEGER as f64).unwrap(),
        ),
    );
    let reply = safe_parsed
        .build_response(&UserActionResponse::Form(UserFormResponse::Submitted {
            values,
        }))
        .unwrap();
    let schema::ElicitationAction::Accept(accept) = reply.action else {
        panic!("expected Accept");
    };
    assert_eq!(
        accept.content.unwrap().get("limit"),
        Some(&schema::ElicitationContentValue::Integer(
            talos_types::MAX_SAFE_FORM_INTEGER
        ))
    );
}

#[test]
fn closed_enums_booleans_and_ambiguous_pairs_route_to_form_while_free_text_stays_question() {
    let closed_enum = schema::ElicitationSchema::new().property(
        "region",
        schema::StringPropertySchema::new()
            .title("Region")
            .enum_values(vec!["us".into(), "eu".into()]),
        true,
    );
    let parsed_enum = from_v2(&v2_form_request("Pick region", closed_enum)).unwrap();
    assert!(
        matches!(
            &parsed_enum,
            FormInteraction::Form { params }
                if matches!(params.fields[0].kind, UserFormFieldKind::SingleSelect { .. })
        ),
        "closed single-field enum must route to Form::SingleSelect, got {parsed_enum:?}"
    );

    let single_bool = schema::ElicitationSchema::new().property(
        "confirm",
        schema::BooleanPropertySchema::new().title("Confirm deploy"),
        false,
    );
    let parsed_bool = from_v2(&v2_form_request("Proceed?", single_bool)).unwrap();
    assert!(
        matches!(
            &parsed_bool,
            FormInteraction::Form { params }
                if matches!(params.fields[0].kind, UserFormFieldKind::Boolean { .. })
        ),
        "single-field boolean must route to Form::Boolean, got {parsed_bool:?}"
    );

    let free_text = schema::ElicitationSchema::new().property(
        "note",
        schema::StringPropertySchema::new().title("Reason"),
        false,
    );
    let parsed_text = from_v2(&v2_form_request("Why?", free_text)).unwrap();
    assert!(matches!(
        &parsed_text,
        FormInteraction::Question { params, custom_field: None, .. } if params.options.is_empty()
    ));

    for (second_key, second_title) in [
        ("other", None),
        ("custom", None),
        ("freeform", None),
        ("notes", Some("Other")),
    ] {
        let mut second = schema::StringPropertySchema::new();
        if let Some(title) = second_title {
            second = second.title(title);
        }
        let ambiguous = schema::ElicitationSchema::new()
            .property(
                "region",
                schema::StringPropertySchema::new().enum_values(vec!["us".into(), "eu".into()]),
                false,
            )
            .property(second_key, second, false);
        let parsed_pair = from_v2(&v2_form_request("Details", ambiguous)).unwrap();
        assert!(
            matches!(parsed_pair, FormInteraction::Form { .. }),
            "ambiguous pair ({second_key}, {second_title:?}) must route to Form, got {parsed_pair:?}"
        );
    }
}
