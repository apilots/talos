use super::*;
use crate::test_support::{KeyCode, KeyEvent, KeyModifiers, MockGatewayClient};
use ratatui::{backend::TestBackend, Terminal};
use std::sync::Arc;
use talos_sdk::{
    AgentSessionActivity, AgentSessionActivityCursor, AgentSessionChild, AgentSessionToolStatus,
    AgentTerminalExitStatus,
};

fn tool(id: &str, status: AgentSessionToolStatus, cancellable: bool) -> AgentSessionTool {
    AgentSessionTool {
        tool_call_id: id.into(),
        title: Some(id.into()),
        status,
        cancellable,
        arguments: None,
        result: None,
        references: Vec::new(),
        locations: Vec::new(),
    }
}
fn terminal(id: &str) -> AgentSessionTerminal {
    AgentSessionTerminal {
        terminal_id: id.into(),
        command: Some(id.into()),
        cwd: None,
        output: Vec::new(),
        output_truncated: false,
        exit_status: None,
        size: None,
        cancellable: true,
    }
}
fn snapshot() -> AgentSessionActivityEvent {
    AgentSessionActivityEvent {
        cursor: AgentSessionActivityCursor {
            session_id: "session-1".into(),
            generation: 7,
            offset: 1,
        },
        occurred_at: 1,
        activity: AgentSessionActivity {
            connection: AgentSessionConnectionState::Connected,
            foreground: AgentForegroundState::Running,
            tools: vec![
                tool("root-tool", AgentSessionToolStatus::Running, true),
                tool("finished-tool", AgentSessionToolStatus::Completed, true),
                tool("uncontrolled-tool", AgentSessionToolStatus::Running, false),
            ],
            terminals: vec![terminal("root-terminal")],
            children: vec![AgentSessionChild {
                messages_truncated: false,
                presentation: Default::default(),
                session_id: "child-1".into(),
                parent_session_id: None,
                messages: Vec::new(),
                tools: vec![tool("child-tool", AgentSessionToolStatus::Paused, true)],
                terminals: vec![terminal("child-terminal")],
                background: None,
                title: Some("Research".into()),
                foreground: AgentForegroundState::RequiresAction,
                background_running: None,
                cancellable: true,
            }],
            ..Default::default()
        },
    }
}
#[test]
fn activity_control_picker_preserves_scope_and_hides_finished_or_uncontrolled_entities() {
    let entries = cancellation_entries(&snapshot());
    assert_eq!(
        entries
            .into_iter()
            .map(|entry| entry.target)
            .collect::<Vec<_>>(),
        vec![
            AgentActivityTarget::Foreground,
            AgentActivityTarget::ToolCall {
                scope: AgentActivityScope::Root,
                tool_call_id: "root-tool".into()
            },
            AgentActivityTarget::Terminal {
                scope: AgentActivityScope::Root,
                terminal_id: "root-terminal".into()
            },
            AgentActivityTarget::Child {
                session_id: "child-1".into()
            },
            AgentActivityTarget::ToolCall {
                scope: AgentActivityScope::Child {
                    session_id: "child-1".into()
                },
                tool_call_id: "child-tool".into()
            },
            AgentActivityTarget::Terminal {
                scope: AgentActivityScope::Child {
                    session_id: "child-1".into()
                },
                terminal_id: "child-terminal".into()
            },
        ]
    );
}
#[test]
fn activity_control_picker_requires_connected_and_active_foregrounds() {
    let mut event = snapshot();
    event.activity.connection = AgentSessionConnectionState::Unknown;
    assert!(cancellation_entries(&event).is_empty());
    event.activity.connection = AgentSessionConnectionState::Disconnected;
    assert!(cancellation_entries(&event).is_empty());
    event.activity.connection = AgentSessionConnectionState::Connected;
    event.activity.foreground = AgentForegroundState::Idle;
    event.activity.children[0].foreground = AgentForegroundState::Unknown;
    event.activity.terminals[0].exit_status = Some(AgentTerminalExitStatus {
        exit_code: None,
        signal: None,
    });
    assert!(cancellation_entries(&event).iter().all(|entry| !matches!(
        entry.target,
        AgentActivityTarget::Foreground
            | AgentActivityTarget::Child { .. }
            | AgentActivityTarget::Terminal {
                scope: AgentActivityScope::Root,
                ..
            }
    )));
}
#[test]
fn activity_control_picker_does_not_select_a_different_target_when_the_previous_one_disappears() {
    let mut event = snapshot();
    let mut picker = ActivityPickerState::new(&event);
    event.activity.foreground = AgentForegroundState::Idle;
    picker.refresh(Some(&event));
    assert!(picker.selected_target().is_none());
    picker.move_selection(1);
    assert_eq!(
        picker.selected_target(),
        Some(AgentActivityTarget::ToolCall {
            scope: AgentActivityScope::Root,
            tool_call_id: "root-tool".into()
        })
    );
}
async fn key(app: &mut TuiApp, code: KeyCode) {
    app.handle_input(KeyEvent::new(code, KeyModifiers::NONE))
        .await
        .unwrap();
}
async fn finish_command(app: &mut TuiApp) {
    tokio::time::timeout(Duration::from_secs(2), async {
        while app.pending_command_update.is_some() {
            tokio::task::yield_now().await;
            app.poll_command_updates();
        }
    })
    .await
    .unwrap();
}
#[tokio::test]
async fn activity_control_f9_keyboard_cancel_preserves_draft_and_ack_does_not_finish_activity() {
    let client = Arc::new(MockGatewayClient::new());
    let mut app = TuiApp::new_with_gateway_client(client.clone());
    app.session_id = Some("session-1".into());
    app.input_buffer = "unfinished draft".into();
    let event = snapshot();
    app.session_activity.latest = Some(event.clone());
    key(&mut app, KeyCode::F(9)).await;
    assert!(app.session_activity.picker.is_some());
    key(&mut app, KeyCode::F(8)).await;
    assert!(app.pending_user_action.is_none());
    key(&mut app, KeyCode::Down).await;
    key(&mut app, KeyCode::Enter).await;
    finish_command(&mut app).await;
    {
        let state = client.state.lock().unwrap();
        assert_eq!(
            state.activity_cancellations,
            vec![CancelSessionActivityRequest {
                session_id: "session-1".into(),
                generation: 7,
                target: AgentActivityTarget::ToolCall {
                    scope: AgentActivityScope::Root,
                    tool_call_id: "root-tool".into()
                }
            }]
        );
        assert!(state.sent_requests.is_empty());
    }
    assert_eq!(app.session_activity.latest, Some(event));
    assert!(app
        .session_activity
        .picker
        .as_ref()
        .unwrap()
        .receipt
        .is_some());
    key(&mut app, KeyCode::Esc).await;
    assert!(app.session_activity.picker.is_none());
    assert_eq!(app.input_buffer, "unfinished draft");
}
#[tokio::test]
async fn activity_control_failed_request_remains_open_and_retries_the_same_typed_target() {
    let client = Arc::new(MockGatewayClient::new());
    client
        .state
        .lock()
        .unwrap()
        .activity_cancel_failures_remaining = 1;
    let mut app = TuiApp::new_with_gateway_client(client.clone());
    app.session_id = Some("session-1".into());
    app.session_activity.latest = Some(snapshot());
    key(&mut app, KeyCode::F(9)).await;
    key(&mut app, KeyCode::Enter).await;
    finish_command(&mut app).await;
    assert!(app
        .session_activity
        .picker
        .as_ref()
        .unwrap()
        .error
        .is_some());
    key(&mut app, KeyCode::Enter).await;
    finish_command(&mut app).await;
    let state = client.state.lock().unwrap();
    assert_eq!(state.activity_cancellations.len(), 2);
    assert_eq!(
        state.activity_cancellations[0],
        state.activity_cancellations[1]
    );
    assert_eq!(
        state.activity_cancellations[1].target,
        AgentActivityTarget::Foreground
    );
    assert!(app
        .session_activity
        .picker
        .as_ref()
        .unwrap()
        .receipt
        .is_some());
}
#[tokio::test]
async fn activity_control_revalidates_connection_before_sending_cancellation() {
    let client = Arc::new(MockGatewayClient::new());
    let mut app = TuiApp::new_with_gateway_client(client.clone());
    app.session_id = Some("session-1".into());
    app.session_activity.latest = Some(snapshot());
    key(&mut app, KeyCode::F(9)).await;
    app.session_activity
        .latest
        .as_mut()
        .unwrap()
        .activity
        .connection = AgentSessionConnectionState::Disconnected;
    key(&mut app, KeyCode::Enter).await;
    assert!(client
        .state
        .lock()
        .unwrap()
        .activity_cancellations
        .is_empty());
    assert!(app
        .session_activity
        .picker
        .as_ref()
        .unwrap()
        .error
        .is_some());
}
#[test]
fn activity_control_picker_renders_targets_and_explicit_keyboard_controls() {
    let picker = ActivityPickerState::new(&snapshot());
    let mut terminal = Terminal::new(TestBackend::new(96, 18)).unwrap();
    terminal
        .draw(|frame| picker.render(frame, frame.area()))
        .unwrap();
    let text = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    assert!(text.contains("Agent activity"));
    assert!(text.contains("Foreground: running"));
    assert!(text.contains("Child Research"));
    assert!(text.contains("Enter request cancellation"));
}

#[tokio::test]
async fn activity_control_keyboard_preserves_native_child_terminal_scope() {
    let client = Arc::new(MockGatewayClient::new());
    let mut app = TuiApp::new_with_gateway_client(client.clone());
    app.session_id = Some("session-1".into());
    app.session_activity.latest = Some(snapshot());
    key(&mut app, KeyCode::F(9)).await;
    for _ in 0..5 {
        key(&mut app, KeyCode::Down).await;
    }
    key(&mut app, KeyCode::Enter).await;
    finish_command(&mut app).await;
    assert_eq!(
        client.state.lock().unwrap().activity_cancellations[0],
        CancelSessionActivityRequest {
            session_id: "session-1".into(),
            generation: 7,
            target: AgentActivityTarget::Terminal {
                scope: AgentActivityScope::Child {
                    session_id: "child-1".into()
                },
                terminal_id: "child-terminal".into()
            }
        }
    );
}
#[tokio::test]
async fn activity_control_rejects_a_stale_picker_generation_until_explicit_reselection() {
    let client = Arc::new(MockGatewayClient::new());
    let mut app = TuiApp::new_with_gateway_client(client.clone());
    app.session_id = Some("session-1".into());
    app.session_activity.latest = Some(snapshot());
    key(&mut app, KeyCode::F(9)).await;
    app.session_activity
        .latest
        .as_mut()
        .unwrap()
        .cursor
        .generation = 8;
    key(&mut app, KeyCode::Enter).await;
    assert!(client
        .state
        .lock()
        .unwrap()
        .activity_cancellations
        .is_empty());
    assert!(app
        .session_activity
        .picker
        .as_ref()
        .unwrap()
        .selected_target()
        .is_none());
    key(&mut app, KeyCode::Down).await;
    key(&mut app, KeyCode::Enter).await;
    finish_command(&mut app).await;
    assert_eq!(
        client.state.lock().unwrap().activity_cancellations[0].generation,
        8
    );
}

#[tokio::test]
async fn activity_control_observation_failure_revokes_stale_controls_until_a_fresh_snapshot_is_selected(
) {
    let client = Arc::new(MockGatewayClient::new());
    client.state.lock().unwrap().activity = Some(snapshot());
    let mut app = TuiApp::new_with_gateway_client(client.clone());
    app.session_id = Some("session-1".into());
    tokio::time::timeout(Duration::from_secs(2), async {
        while app.session_activity.latest.is_none() {
            app.poll_session_activity().await;
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    key(&mut app, KeyCode::F(9)).await;
    assert!(app
        .session_activity
        .picker
        .as_ref()
        .unwrap()
        .selected_target()
        .is_some());
    client
        .state
        .lock()
        .unwrap()
        .activity_read_failures_remaining = 1;
    app.session_activity.request_refresh();
    tokio::time::timeout(Duration::from_secs(2), async {
        while app.session_activity.observation_error().is_none() {
            app.poll_session_activity().await;
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        app.session_activity
            .latest
            .as_ref()
            .unwrap()
            .activity
            .connection,
        AgentSessionConnectionState::Connected
    );
    assert_eq!(app.cancellable_session_activity_count(), 0);
    assert!(app
        .session_activity
        .picker
        .as_ref()
        .unwrap()
        .entries
        .is_empty());
    assert!(app
        .session_activity
        .picker
        .as_ref()
        .unwrap()
        .selected_target()
        .is_none());
    key(&mut app, KeyCode::Enter).await;
    assert!(client
        .state
        .lock()
        .unwrap()
        .activity_cancellations
        .is_empty());
    app.session_activity.request_refresh();
    tokio::time::timeout(Duration::from_secs(2), async {
        while app.session_activity.observation_error().is_some() {
            app.poll_session_activity().await;
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(app.cancellable_session_activity_count() > 0);
    assert!(app
        .session_activity
        .picker
        .as_ref()
        .unwrap()
        .selected_target()
        .is_none());
    key(&mut app, KeyCode::Enter).await;
    assert!(client
        .state
        .lock()
        .unwrap()
        .activity_cancellations
        .is_empty());
    key(&mut app, KeyCode::Down).await;
    key(&mut app, KeyCode::Enter).await;
    finish_command(&mut app).await;
    assert_eq!(client.state.lock().unwrap().activity_cancellations.len(), 1);
}
