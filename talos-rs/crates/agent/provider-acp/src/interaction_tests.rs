use super::*;
use talos_agent_api::{
    AgentMessage, AgentMessageBlock, AgentMessageBlockContent, AgentMessageBlockStatus,
    AgentMessageRole, AgentMessageStatus,
};
use talos_error::ErrorCode;
use talos_types::{AgentUserContent, UserActionResponse};

fn reply(action_id: &str, option_id: &str) -> AgentMessage {
    AgentMessage {
        message_id: "reply".into(),
        turn_id: "turn".into(),
        role: AgentMessageRole::User,
        status: AgentMessageStatus::Completed,
        blocks: vec![AgentMessageBlock {
            block_id: "reply-block".into(),
            status: AgentMessageBlockStatus::Completed,
            content: AgentMessageBlockContent::UserContent(AgentUserContent::UserActionResponse {
                action_id: action_id.into(),
                response: UserActionResponse::ExternalPermission(
                    ExternalPermissionResponse::SelectedOption {
                        option_id: option_id.into(),
                    },
                ),
            }),
            started_at: 0,
            completed_at: Some(0),
        }],
        created_at: 0,
        completed_at: Some(0),
    }
}

#[test]
fn permission_preserves_native_reject_choice_and_rejects_wrong_action_or_unadvertised_id() {
    let request = schema::RequestPermissionRequest::new(
        "native",
        "Delete fixture",
        vec![schema::PermissionOption::new(
            "opaque-reject",
            "Reject always",
            schema::PermissionOptionKind::RejectAlways,
        )],
    )
    .description("Operation requires permission");
    assert_eq!(
        request_params(&request),
        ExternalPermissionParams {
            title: "Delete fixture".into(),
            description: Some("Operation requires permission".into()),
            subject: None,
            options: vec![ExternalPermissionOption {
                id: "opaque-reject".into(),
                label: "Reject always".into(),
                kind: ExternalPermissionOptionKind::RejectAlways
            }],
        }
    );
    assert_eq!(
        permission_response(&request, "action-1", &reply("action-1", "opaque-reject")).unwrap(),
        schema::RequestPermissionResponse::new(schema::RequestPermissionOutcome::Selected(
            schema::SelectedPermissionOutcome::new("opaque-reject")
        ))
    );
    assert!(
        permission_response(&request, "action-1", &reply("action-2", "opaque-reject"))
            .unwrap_err()
            .is_code(ErrorCode::Conflict)
    );
    assert!(
        permission_response(&request, "action-1", &reply("action-1", "invented-allow"))
            .unwrap_err()
            .is_code(ErrorCode::InvalidRequest)
    );
}
