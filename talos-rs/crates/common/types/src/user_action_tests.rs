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
