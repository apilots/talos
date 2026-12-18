use std::collections::BTreeMap;

use super::*;
use talos_types::{
    UserActionResponse, UserFormFieldKind, UserFormNumber, UserFormOption, UserFormTextFormat,
    UserFormValue,
};

fn arguments() -> Value {
    serde_json::json!({
        "title": "Deployment Form",
        "description": "Provide rollout parameters",
        "fields": [
            {
                "name": "email",
                "label": "Contact Email",
                "required": true,
                "kind": { "type": "text", "format": "email", "minLength": 5 }
            },
            {
                "name": "env",
                "label": "Environment",
                "required": true,
                "kind": {
                    "type": "singleSelect",
                    "options": [
                        { "id": "staging", "label": "Staging" },
                        { "id": "prod", "label": "Production" }
                    ],
                    "default": "staging"
                }
            },
            {
                "name": "regions",
                "label": "Regions",
                "required": false,
                "kind": {
                    "type": "multiSelect",
                    "options": [
                        { "id": "us", "label": "US" },
                        { "id": "eu", "label": "EU" }
                    ],
                    "minItems": 1,
                    "maxItems": 2
                }
            },
            {
                "name": "dryRun",
                "label": "Dry Run",
                "required": false,
                "kind": { "type": "boolean", "default": true }
            },
            {
                "name": "replicas",
                "label": "Replicas",
                "required": true,
                "kind": { "type": "number", "integer": true, "minimum": 1, "maximum": 5 }
            }
        ]
    })
}

fn context(response: Option<UserActionResponse>) -> ToolContext {
    let mut context = ToolContext::new("session-1", "user-1");
    context.bind_current_call_id("call-form-1");
    if let Some(response) = response {
        context.set_user_action_response("call-form-1", response);
    }
    context
}

#[tokio::test]
async fn initial_call_returns_typed_form_pending() {
    let outcome = AskUserFormTool
        .execute_outcome(arguments(), context(None))
        .await
        .expect("form should become pending");

    assert_eq!(
        outcome,
        ToolDispatchOutcome::pending_form(
            "AskUserForm",
            UserFormParams {
                title: "Deployment Form".into(),
                description: Some("Provide rollout parameters".into()),
                fields: vec![
                    UserFormField {
                        name: "email".into(),
                        label: "Contact Email".into(),
                        description: None,
                        required: true,
                        kind: UserFormFieldKind::Text {
                            min_length: Some(5),
                            max_length: None,
                            format: Some(UserFormTextFormat::Email),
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
                                    description: None,
                                },
                            ],
                            default: Some("staging".into()),
                        },
                    },
                    UserFormField {
                        name: "regions".into(),
                        label: "Regions".into(),
                        description: None,
                        required: false,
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
                            ],
                            min_items: Some(1),
                            max_items: Some(2),
                            default: None,
                        },
                    },
                    UserFormField {
                        name: "dryRun".into(),
                        label: "Dry Run".into(),
                        description: None,
                        required: false,
                        kind: UserFormFieldKind::Boolean {
                            default: Some(true)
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
                            maximum: Some(UserFormNumber::new(5.0).unwrap()),
                            default: None,
                        },
                    },
                ],
            },
        )
    );
}

#[tokio::test]
async fn submitted_and_cancelled_responses_resume_with_validated_tool_results() {
    let values = BTreeMap::from([
        (
            "email".into(),
            UserFormValue::Text("ops@example.com".into()),
        ),
        ("env".into(), UserFormValue::Single("prod".into())),
        ("regions".into(), UserFormValue::Multi(vec!["us".into()])),
        ("dryRun".into(), UserFormValue::Boolean(false)),
        (
            "replicas".into(),
            UserFormValue::Number(UserFormNumber::new(3.0).unwrap()),
        ),
    ]);
    let submitted = AskUserFormTool
        .execute_outcome(
            arguments(),
            context(Some(UserActionResponse::Form(
                UserFormResponse::Submitted { values },
            ))),
        )
        .await
        .expect("submitted form should resume");

    let ToolOutputPayload::Function {
        structured_content, ..
    } = submitted.payload().expect("resumed form should execute")
    else {
        panic!("expected function payload");
    };
    assert_eq!(
        structured_content,
        &Some(serde_json::json!({
            "title": "Deployment Form",
            "status": "submitted",
            "values": {
                "email": { "type": "text", "value": "ops@example.com" },
                "env": { "type": "single", "value": "prod" },
                "regions": { "type": "multi", "value": ["us"] },
                "dryRun": { "type": "boolean", "value": false },
                "replicas": { "type": "number", "value": 3.0 }
            }
        }))
    );

    let cancelled = AskUserFormTool
        .execute_outcome(
            arguments(),
            context(Some(UserActionResponse::Form(UserFormResponse::Cancelled))),
        )
        .await
        .expect("cancelled form should resume");
    let ToolOutputPayload::Function {
        structured_content, ..
    } = cancelled.payload().expect("cancelled form should execute")
    else {
        panic!("expected function payload");
    };
    assert_eq!(
        structured_content,
        &Some(serde_json::json!({
            "title": "Deployment Form",
            "status": "cancelled"
        }))
    );
}

#[tokio::test]
async fn invalid_form_definition_or_response_fails_closed() {
    let empty_fields = serde_json::json!({
        "title": "Empty",
        "fields": []
    });
    assert!(AskUserFormTool
        .execute_outcome(empty_fields, context(None))
        .await
        .is_err());

    let missing_required = UserActionResponse::Form(UserFormResponse::Submitted {
        values: BTreeMap::from([("env".into(), UserFormValue::Single("prod".into()))]),
    });
    assert!(AskUserFormTool
        .execute_outcome(arguments(), context(Some(missing_required)))
        .await
        .is_err());

    let non_integer = UserActionResponse::Form(UserFormResponse::Submitted {
        values: BTreeMap::from([
            (
                "email".into(),
                UserFormValue::Text("ops@example.com".into()),
            ),
            ("env".into(), UserFormValue::Single("prod".into())),
            (
                "replicas".into(),
                UserFormValue::Number(UserFormNumber::new(2.5).unwrap()),
            ),
        ]),
    });
    assert!(AskUserFormTool
        .execute_outcome(arguments(), context(Some(non_integer)))
        .await
        .is_err());
}

#[test]
fn parameters_schema_describes_all_field_kinds_and_required_variant_properties() {
    let schema = AskUserFormTool
        .parameters_schema()
        .expect("AskUserForm should expose JSON schema");
    let variants = schema["properties"]["fields"]["items"]["properties"]["kind"]["oneOf"]
        .as_array()
        .expect("kind schema must expose oneOf variants");
    assert_eq!(variants.len(), 5);

    let find = |kind: &str| {
        variants
            .iter()
            .find(|v| v["properties"]["type"]["const"] == kind)
            .unwrap_or_else(|| panic!("missing variant schema for {kind}"))
    };

    let number = find("number");
    assert_eq!(number["required"], serde_json::json!(["type", "integer"]));
    assert!(number["properties"]["minimum"].is_object());
    assert!(number["properties"]["maximum"].is_object());
    assert!(number["properties"]["default"].is_object());

    let single = find("singleSelect");
    assert_eq!(single["required"], serde_json::json!(["type", "options"]));
    assert_eq!(
        single["properties"]["options"]["items"]["required"],
        serde_json::json!(["id", "label"])
    );

    let multi = find("multiSelect");
    assert_eq!(multi["required"], serde_json::json!(["type", "options"]));
    assert!(multi["properties"]["minItems"].is_object());
    assert!(multi["properties"]["maxItems"].is_object());

    let text = find("text");
    assert_eq!(text["required"], serde_json::json!(["type"]));
    assert!(text["properties"]["format"]["enum"].is_array());

    let boolean = find("boolean");
    assert_eq!(boolean["required"], serde_json::json!(["type"]));
    assert_eq!(boolean["properties"]["default"]["type"], "boolean");
}
