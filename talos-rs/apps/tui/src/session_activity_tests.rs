use super::*;
use crate::test_support::MockGatewayClient;
use std::sync::Arc;
use talos_sdk::*;

fn activity() -> AgentSessionActivityEvent {
    AgentSessionActivityEvent {
        cursor: AgentSessionActivityCursor {
            session_id: "session-1".into(),
            generation: 7,
            offset: 1,
        },
        occurred_at: 1,
        activity: AgentSessionActivity {
            pending_actions: vec![PendingUserAction {
                external_scope: None,
                action_id: "permission-1".into(),
                call_id: "call-1".into(),
                item_id: None,
                state: UserActionState::Pending,
                params: UserActionParams::ExternalPermission(ExternalPermissionParams {
                    scope: ExternalInteractionScope::Session {
                        session_id: "vendor-session".into(),
                        tool_call_id: Some("call-1".into()),
                    },
                    title: "Approve operation".into(),
                    description: None,
                    subject: None,
                    options: vec![ExternalPermissionOption {
                        id: "deny".into(),
                        label: "Deny".into(),
                        kind: ExternalPermissionOptionKind::RejectOnce,
                    }],
                }),
            }],
            ..Default::default()
        },
    }
}

#[tokio::test]
async fn session_activity_poll_preserves_composer_and_requires_explicit_open() {
    let client = Arc::new(MockGatewayClient::new());
    client.state.lock().unwrap().activity = Some(activity());
    let mut app = TuiApp::new_with_gateway_client(client);
    app.session_id = Some("session-1".into());
    app.input_buffer = "unfinished draft".into();
    for _ in 0..20 {
        app.poll_session_activity().await;
        if app.session_activity.latest.is_some() {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(
        (app.input_buffer.as_str(), app.pending_user_action.is_some()),
        ("unfinished draft", false)
    );
    assert!(app.session_activity.picker.is_none());
    assert!(app.session_activity.details.is_none());
    app.open_session_activity_action();
    assert_eq!(
        app.pending_user_action
            .as_ref()
            .and_then(|action| action.activity_generation),
        Some(7)
    );
}

#[tokio::test]
async fn session_activity_response_uses_generation_without_starting_a_turn() {
    let client = Arc::new(MockGatewayClient::new());
    let mut app = TuiApp::new_with_gateway_client(client.clone());
    app.session_id = Some("session-1".into());
    app.session_activity.latest = Some(activity());
    app.open_session_activity_action();
    app.submit_pending_user_action();
    for _ in 0..20 {
        tokio::task::yield_now().await;
        app.poll_command_updates();
        if app.pending_command_update.is_none() {
            break;
        }
    }
    let state = client.state.lock().unwrap();
    assert_eq!(
        (
            state.activity_responses.len(),
            state.submitted_turn_inputs.len()
        ),
        (1, 0)
    );
    assert_eq!(state.activity_responses[0].generation, 7);
}
