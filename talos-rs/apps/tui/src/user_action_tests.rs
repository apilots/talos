use super::*;
use crate::test_support::{
    timeline_event, turn_completed_event, KeyCode, KeyEvent, KeyModifiers, MockGatewayClient,
};
use crate::TuiApp;
use ratatui::{backend::TestBackend, Terminal};
use std::sync::Arc;
use talos_sdk::SubmitTurnInput;
use talos_sdk::{QuestionOption, QuestionParams, SandboxApprovalParams, SandboxApprovalReason};

fn pending(params: UserActionParams) -> PendingUserAction {
    PendingUserAction {
        action_id: "action-1".to_string(),
        call_id: "call-1".to_string(),
        item_id: Some("item-1".to_string()),
        state: UserActionState::Pending,
        params,
    }
}

#[test]
fn question_supports_server_option_and_bounded_other_text() {
    let action = pending(UserActionParams::Question(QuestionParams {
        header: "Release".to_string(),
        question: "How should this proceed?".to_string(),
        options: vec![QuestionOption {
            id: "now".to_string(),
            label: "Release now".to_string(),
            description: "Publish immediately".to_string(),
        }],
    }));
    let mut state = PendingActionState::new("turn-1".to_string(), action);
    assert_eq!(
        state.confirm(),
        Some(UserActionResponse::Question(
            QuestionAnswer::SelectedOption {
                option_id: "now".to_string(),
            }
        ))
    );

    state.move_selection(1);
    assert_eq!(state.confirm(), None);
    for value in "Wait".chars() {
        state.insert_char(value);
    }
    assert_eq!(
        state.confirm(),
        Some(UserActionResponse::Question(QuestionAnswer::FreeForm {
            text: "Wait".to_string(),
        }))
    );
}

#[test]
fn approval_only_returns_server_supplied_decisions() {
    let action = pending(UserActionParams::SandboxApproval(SandboxApprovalParams {
        tool_name: "Bash".to_string(),
        reason: SandboxApprovalReason::RiskyCommand,
        presentation: SandboxApprovalPresentation::Command {
            command: "rm output.txt".to_string(),
            cwd: "/workspace".to_string(),
            risk_summary: None,
        },
        available_decisions: vec![
            SandboxApprovalDecision::AllowOnce,
            SandboxApprovalDecision::Deny,
            SandboxApprovalDecision::Cancel,
        ],
    }));
    let mut state = PendingActionState::new("turn-1".to_string(), action);

    assert_eq!(
        state.confirm(),
        Some(UserActionResponse::SandboxApproval(
            SandboxApprovalDecision::AllowOnce
        ))
    );
    state.move_selection(1);
    assert_eq!(
        state.confirm(),
        Some(UserActionResponse::SandboxApproval(
            SandboxApprovalDecision::Deny
        ))
    );
}

#[test]
fn question_panel_renders_options_other_and_bounded_instructions() {
    let state = PendingActionState::new(
        "turn-1".to_string(),
        pending(UserActionParams::Question(QuestionParams {
            header: "Release".to_string(),
            question: "How should this proceed?".to_string(),
            options: vec![QuestionOption {
                id: "now".to_string(),
                label: "Release now".to_string(),
                description: "Publish immediately".to_string(),
            }],
        })),
    );
    let backend = TestBackend::new(80, 20);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| state.render(frame, frame.area()))
        .unwrap();
    let text = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();

    assert!(text.contains("Talos needs your input"));
    assert!(text.contains("How should this proceed?"));
    assert!(text.contains("Release now"));
    assert!(text.contains("Other"));
    assert!(text.contains("Esc keeps the action pending"));
}

#[tokio::test]
async fn permissions_command_updates_the_idle_session_through_gateway() {
    let client = Arc::new(MockGatewayClient::new());
    let mut app = TuiApp::new_with_gateway_client(client);
    app.session_id = Some("sess-test".to_string());
    assert_eq!(app.permission_label(None), "Unknown");
    app.execute_command("/permissions").await.unwrap();
    assert!(app.permission_picker.is_none());
    app.default_permission_mode = Some(talos_sdk::UserPermissionMode::FullAccess);
    app.permission_override = Some(talos_sdk::UserPermissionMode::AskForApproval);

    app.execute_command("/permissions").await.unwrap();
    app.permission_picker
        .as_mut()
        .expect("permission picker")
        .move_selection(1);
    app.confirm_permission_picker();
    app.pending_command_task.take().unwrap().await.unwrap();
    app.poll_command_updates();

    assert_eq!(
        app.permission_override,
        Some(talos_sdk::UserPermissionMode::ApproveForMe)
    );

    app.execute_command("/permissions").await.unwrap();
    let picker = app.permission_picker.as_mut().unwrap();
    picker.move_selection(-1);
    picker.move_selection(-1);
    app.confirm_permission_picker();
    assert!(app.pending_command_update.is_none());
    assert!(app.permission_picker.is_some());
    app.confirm_permission_picker();
    app.pending_command_task.take().unwrap().await.unwrap();
    app.poll_command_updates();
    assert_eq!(app.permission_override, None);
    assert_eq!(app.permission_label(None), "Full access");
}

#[tokio::test]
async fn permissions_command_is_rejected_while_a_turn_is_active() {
    let mut app = TuiApp::build(None);
    app.session_id = Some("sess-test".to_string());
    app.in_flight = true;
    app.default_permission_mode = Some(talos_sdk::UserPermissionMode::AskForApproval);

    app.execute_command("/permissions").await.unwrap();

    assert!(app.permission_picker.is_none());
}

#[tokio::test]
async fn escape_never_approves_or_cancels_a_pending_action() {
    let client = Arc::new(MockGatewayClient::new());
    let mut app = TuiApp::new_with_gateway_client(client.clone());
    app.session_id = Some("sess-test".to_string());
    app.in_flight = true;
    app.pending_user_action = Some(PendingActionState::new(
        "turn-1".to_string(),
        pending(UserActionParams::SandboxApproval(SandboxApprovalParams {
            tool_name: "Bash".to_string(),
            reason: SandboxApprovalReason::RiskyCommand,
            presentation: SandboxApprovalPresentation::Command {
                command: "rm output.txt".to_string(),
                cwd: "/workspace".to_string(),
                risk_summary: None,
            },
            available_decisions: vec![SandboxApprovalDecision::AllowOnce],
        })),
    ));

    app.handle_input(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
        .await
        .unwrap();

    assert!(app.pending_user_action.is_some());
    assert!(client
        .state
        .lock()
        .unwrap()
        .submitted_turn_inputs
        .is_empty());
    assert!(client.state.lock().unwrap().cancelled_sessions.is_empty());
}

#[tokio::test]
async fn submit_uses_the_canonical_request_once_and_disables_the_action() {
    let client = Arc::new(MockGatewayClient::new());
    let mut app = TuiApp::new_with_gateway_client(client.clone());
    app.session_id = Some("sess-test".to_string());
    app.last_stream_sequence = Some(12);
    app.last_stream_event_id = Some("ev_12".to_string());
    app.pending_user_action = Some(PendingActionState::new(
        "turn-1".to_string(),
        pending(UserActionParams::Question(QuestionParams {
            header: "Release".to_string(),
            question: "Proceed?".to_string(),
            options: vec![QuestionOption {
                id: "yes".to_string(),
                label: "Yes".to_string(),
                description: "Continue".to_string(),
            }],
        })),
    ));

    app.submit_pending_user_action();
    app.submit_pending_user_action();
    for _ in 0..20 {
        tokio::task::yield_now().await;
        app.poll_command_updates();
        if !client
            .state
            .lock()
            .unwrap()
            .submitted_turn_inputs
            .is_empty()
        {
            break;
        }
    }

    let requests = client.state.lock().unwrap().submitted_turn_inputs.clone();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].identity.session_id, "sess-test");
    assert_eq!(requests[0].identity.turn_id, "turn-1");
    assert!(matches!(
        &requests[0].input,
        SubmitTurnInput::UserActionResponse { action_id, .. } if action_id == "action-1"
    ));
    assert_eq!(
        app.pending_user_action
            .as_ref()
            .map(|state| state.action.state),
        Some(UserActionState::Resuming)
    );
    assert_eq!(app.last_stream_sequence, None);
    assert_eq!(app.last_stream_event_id.as_deref(), Some("ev_12"));
}

#[test]
fn waiting_and_resumed_message_events_own_the_action_lifecycle() {
    let mut app = TuiApp::build(None);
    app.session_id = Some("sess-test".to_string());
    let action = pending(UserActionParams::Question(QuestionParams {
        header: "Release".to_string(),
        question: "Proceed?".to_string(),
        options: Vec::new(),
    }));
    let requested = timeline_event(
        "sess-test",
        1,
        talos_sdk::AgentEventPayload::WaitingForInput(talos_sdk::AgentPendingInput::UserAction {
            action,
        }),
    );
    app.handle_stream_event(requested);
    assert!(app.pending_user_action.is_some());

    let resumed = timeline_event(
        "sess-test",
        2,
        talos_sdk::AgentEventPayload::MessageStarted(talos_sdk::AgentMessageStarted {
            message: talos_sdk::AgentMessage {
                message_id: "message-resume".to_string(),
                turn_id: "turn-test".to_string(),
                role: talos_sdk::AgentMessageRole::User,
                status: talos_sdk::AgentMessageStatus::InProgress,
                blocks: Vec::new(),
                created_at: 2,
                completed_at: None,
            },
        }),
    );
    app.handle_stream_event(resumed);
    assert_eq!(
        app.pending_user_action.as_ref().unwrap().action.action_id,
        "action-1"
    );

    let mut answer = crate::test_support::completed_text_message(
        "message-resume",
        talos_sdk::AgentMessageRole::User,
        "",
    );
    answer.turn_id = "turn-test".into();
    answer.blocks[0].content = talos_sdk::AgentMessageBlockContent::UserContent(
        talos_sdk::AgentUserContent::UserActionResponse {
            action_id: "action-1".into(),
            response: UserActionResponse::Question(QuestionAnswer::FreeForm {
                text: "Proceed".into(),
            }),
        },
    );
    app.handle_stream_event(timeline_event(
        "sess-test",
        3,
        talos_sdk::AgentEventPayload::MessageCompleted(answer),
    ));
    assert!(app.pending_user_action.is_none());
}

#[test]
fn remote_stop_dismisses_the_live_action_without_a_response_message() {
    let mut app = TuiApp::build(None);
    app.session_id = Some("sess-test".into());
    let action = pending(UserActionParams::Question(QuestionParams {
        header: "Release".into(),
        question: "Proceed?".into(),
        options: Vec::new(),
    }));
    app.handle_stream_event(timeline_event(
        "sess-test",
        1,
        talos_sdk::AgentEventPayload::UserActionRequested(
            talos_sdk::AgentPendingInput::UserAction { action },
        ),
    ));
    assert!(app.pending_user_action.is_some());
    app.handle_stream_event(timeline_event(
        "sess-test",
        2,
        talos_sdk::AgentEventPayload::TurnFailed(talos_sdk::AgentTurnFailed {
            error: talos_error::ApiError {
                code: talos_error::ErrorCode::Cancelled,
                message: "Turn cancelled".into(),
                localization: None,
            },
            retryable: false,
        }),
    ));
    assert!(app.pending_user_action.is_none());
    assert!(!app.in_flight);
}

#[test]
fn waiting_user_action_completion_preserves_the_reconnect_cursor() {
    let mut app = TuiApp::build(None);
    app.session_id = Some("sess-test".to_string());
    app.pending_user_action = Some(PendingActionState::new(
        "turn-test".to_string(),
        pending(UserActionParams::Question(QuestionParams {
            header: "Release".to_string(),
            question: "Proceed?".to_string(),
            options: Vec::new(),
        })),
    ));

    app.handle_stream_event(turn_completed_event("sess-test", 12));

    assert!(app.pending_user_action.is_none());
    assert_eq!(app.last_stream_event_id.as_deref(), Some("ev_12"));
    assert_eq!(app.last_stream_sequence, None);
}

#[tokio::test]
async fn recovery_restores_the_server_owned_pending_action() {
    let client = Arc::new(MockGatewayClient::new());
    let mut app = TuiApp::new_with_gateway_client(client);
    app.session_id = Some("sess-test".to_string());
    let action = pending(UserActionParams::Question(QuestionParams {
        header: "Release".to_string(),
        question: "Proceed?".to_string(),
        options: Vec::new(),
    }));
    let waiting = timeline_event(
        "sess-test",
        1,
        talos_sdk::AgentEventPayload::WaitingForInput(talos_sdk::AgentPendingInput::UserAction {
            action,
        }),
    );
    let response = talos_sdk::RecoverTimelineResponse {
        replay: talos_sdk::TimelineReplay {
            events: vec![waiting],
            high_water_mark_event_id: Some("ev_1".to_string()),
            next_cursor: None,
            last_event_seq: 1,
            cursor_status: talos_sdk::TimelineCursorStatus::Current,
        },
        active_turn: Some(talos_sdk::TimelineActiveTurn {
            automation_input: None,
            identity: talos_sdk::AgentTurnRef::new("sess-test", "turn-test"),
            initial_message_id: Some("msg-1".to_string()),
            state: talos_sdk::ActiveTurnState::WaitingForInput,
            cancellation_requested: false,
            last_event_id: "ev_1".to_string(),
            updated_at: 1,
        }),
    };

    app.replay_recovery_snapshot(response);

    assert_eq!(
        app.pending_user_action
            .as_ref()
            .map(|state| state.action.action_id.as_str()),
        Some("action-1")
    );
    app.abort_pending_stream_task();
}

#[test]
fn external_permission_keeps_native_option_identity_and_cancel_without_free_form() {
    let action = pending(UserActionParams::ExternalPermission(
        talos_sdk::ExternalPermissionParams {
            title: "Run command".into(),
            description: None,
            subject: None,
            options: vec![talos_sdk::ExternalPermissionOption {
                id: "native/allow-always:42".into(),
                label: "Allow for this Session".into(),
                kind: talos_sdk::ExternalPermissionOptionKind::AllowAlways,
            }],
        },
    ));
    let mut state = PendingActionState::new("turn-1".into(), action);
    assert_eq!(
        state.confirm(),
        Some(UserActionResponse::ExternalPermission(
            ExternalPermissionResponse::SelectedOption {
                option_id: "native/allow-always:42".into()
            }
        ))
    );
    state.move_selection(1);
    assert_eq!(
        state.confirm(),
        Some(UserActionResponse::ExternalPermission(
            ExternalPermissionResponse::Cancelled
        ))
    );
    assert!(!state.is_editing_other());
}
