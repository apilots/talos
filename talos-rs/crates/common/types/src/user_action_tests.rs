use super::*;

fn permission() -> UserActionParams {
    UserActionParams::ExternalPermission(ExternalPermissionParams {
        scope: crate::ExternalInteractionScope::Session {
            session_id: "vendor-session".into(),
            tool_call_id: Some("call-3".into()),
        },
        title: "Run command".into(),
        description: None,
        subject: Some(Box::new(ExternalPermissionSubject::Command {
            command: "cargo check".into(),
            cwd: "/workspace".into(),
            tool_call_id: Some("call-1".into()),
            terminal_id: None,
        })),
        options: vec![ExternalPermissionOption {
            id: "allow-once".into(),
            label: "Allow once".into(),
            kind: ExternalPermissionOptionKind::AllowOnce,
        }],
    })
}

#[test]
fn external_permission_only_accepts_its_advertised_option() {
    assert!(permission()
        .validate_response(&UserActionResponse::ExternalPermission(
            ExternalPermissionResponse::SelectedOption {
                option_id: "missing".into()
            },
        ))
        .is_err());
}

#[test]
fn external_permission_can_be_cancelled_without_an_option() {
    assert!(permission()
        .validate_response(&UserActionResponse::ExternalPermission(
            ExternalPermissionResponse::Cancelled
        ))
        .is_ok());
}

#[test]
fn external_permission_rejects_semantic_free_form_answers() {
    assert!(permission()
        .validate_response(&UserActionResponse::Question(QuestionAnswer::FreeForm {
            text: "yes".into()
        }))
        .is_err());
}

#[test]
fn external_permission_response_wire_has_no_free_form_variant() {
    assert!(
        serde_json::from_value::<ExternalPermissionResponse>(serde_json::json!({
            "type": "freeForm", "text": "yes"
        }))
        .is_err()
    );
}
