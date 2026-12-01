use super::*;
use crate::test_support::{KeyCode, KeyEvent, KeyModifiers, MockGatewayClient};
use ratatui::{backend::TestBackend, Terminal};
use std::sync::Arc;
use talos_types::talos::{TalosToolDiffHunk, TalosToolDiffLine, TalosToolFileDiff};

fn message(text: &str) -> AgentSessionMessage {
    AgentSessionMessage {
        truncated: false,
        message_id: text.into(),
        kind: AgentSessionMessageKind::Assistant,
        blocks: vec![AgentMessageBlockContent::AssistantText(
            AgentAssistantText {
                phase: AgentAssistantTextPhase::Commentary,
                text: text.into(),
            },
        )],
    }
}
fn terminal(command: &str, output: Vec<u8>) -> AgentSessionTerminal {
    AgentSessionTerminal {
        terminal_id: command.into(),
        command: Some(command.into()),
        cwd: Some("/workspace".into()),
        output,
        output_truncated: true,
        exit_status: Some(AgentTerminalExitStatus {
            exit_code: Some(9),
            signal: Some("TERM".into()),
        }),
        size: Some(AgentTerminalSize {
            columns: 80,
            rows: 24,
        }),
        cancellable: false,
    }
}
fn snapshot() -> AgentSessionActivityEvent {
    let presentation = AgentSessionPresentation {
        plans: vec![AgentSessionPlan {
            plan_id: "plan".into(),
            content: AgentSessionPlanContent::Items(vec![AgentSessionPlanEntry {
                content: "Inspect retained work".into(),
                priority: AgentSessionPlanPriority::High,
                status: AgentSessionPlanStatus::Running,
            }]),
        }],
        usage: Some(AgentSessionUsage {
            used: Some(u64::MAX),
            size: None,
            cost: Some(AgentSessionCost {
                amount: 0.25,
                currency: "USD".into(),
            }),
            tokens: Some(AgentExternalTokenUsage {
                input_tokens: Some(4),
                ..Default::default()
            }),
        }),
        notices: vec![AgentSessionNotice {
            severity: AgentSessionNoticeSeverity::Warning,
            title: "Watch notice".into(),
            description: Some("Background still running".into()),
        }],
        compactions: vec![AgentSessionCompaction {
            compaction_id: "compaction".into(),
            status: AgentSessionCompactionStatus::Completed,
            summary: vec![TalosContentItem::Text {
                text: "Compacted summary".into(),
            }],
            error: None,
        }],
    };
    AgentSessionActivityEvent {
        cursor: AgentSessionActivityCursor {
            session_id: "session-1".into(),
            generation: 7,
            offset: 1,
        },
        occurred_at: 1,
        activity: AgentSessionActivity {
            messages_truncated: true,
            connection: AgentSessionConnectionState::Connected,
            foreground: AgentForegroundState::Idle,
            messages: vec![message("Background assistant")],
            tools: vec![AgentSessionTool {
                tool_call_id: "native-tool".into(),
                title: Some("Edit retained file".into()),
                status: AgentSessionToolStatus::Completed,
                cancellable: false,
                arguments: Some(serde_json::json!({"clear":[],"nested":{}}).into()),
                result: Some(AgentToolResult {
                    metrics: None,
                    call_id: "native-tool".into(),
                    tool_name: "Edit".into(),
                    is_error: false,
                    content: vec![TalosContentItem::Diff {
                        files: vec![TalosToolFileDiff {
                            path: "/workspace/file.rs".into(),
                            operation: Some(TalosFileChangeOperation::Modify),
                            old_path: None,
                            hunks: vec![TalosToolDiffHunk {
                                old_start: Some(1),
                                old_lines: Some(1),
                                new_start: Some(1),
                                new_lines: Some(1),
                                lines: vec![
                                    TalosToolDiffLine::Removed {
                                        text: "before".into(),
                                    },
                                    TalosToolDiffLine::Added {
                                        text: "after".into(),
                                    },
                                ],
                            }],
                            truncated: false,
                        }],
                    }],
                }),
                locations: vec![AgentToolLocation {
                    path: "/workspace/file.rs".into(),
                    line: Some(8),
                }],
                references: vec![AgentToolReference::Terminal {
                    terminal_id: "native-terminal".into(),
                }],
            }],
            terminals: vec![terminal(
                "root command",
                b"\x1b[31mred\x1b[0m\r\nsafe\x1b]52;c;SECRET_CLIPBOARD\x07\r\n\xffend".to_vec(),
            )],
            presentation,
            children: vec![AgentSessionChild {
                messages_truncated: false,
                presentation: AgentSessionPresentation {
                    plans: vec![AgentSessionPlan {
                        plan_id: "child-plan".into(),
                        content: AgentSessionPlanContent::Markdown(
                            "Child plan final marker".into(),
                        ),
                    }],
                    ..Default::default()
                },
                session_id: "child-1".into(),
                parent_session_id: None,
                messages: vec![message("Child reply")],
                tools: Vec::new(),
                terminals: vec![terminal("child command", b"Child terminal output".to_vec())],
                background: Some(Vec::new()),
                title: Some("Research".into()),
                foreground: AgentForegroundState::Idle,
                background_running: Some(false),
                cancellable: false,
            }],
            ..Default::default()
        },
    }
}
#[test]
fn activity_details_renders_native_root_child_tool_terminal_and_presentation_content_safely() {
    let event = snapshot();
    let original = event.clone();
    let rendered = detail_lines(&event, None, 240)
        .iter()
        .map(Line::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    for expected in [
        "Background assistant",
        "Child reply",
        "Child terminal output",
        "Location: /workspace/file.rs:8",
        "Modified: /workspace/file.rs",
        "-before",
        "+after",
        "\"clear\": []",
        "\"nested\": {}",
        "red\nsafe\n�end",
        "Earlier terminal output truncated",
        "code 9",
        "TERM",
        "Inspect retained work",
        "18446744073709551615",
        "Reported cost: 0.25 USD",
        "Watch notice",
        "Compacted summary",
        "Child plan final marker",
    ] {
        assert!(
            rendered.contains(expected),
            "Missing visible activity content: {expected}"
        );
    }
    assert!(!rendered.contains("SECRET_CLIPBOARD"));
    assert!(!rendered.contains('\x1b'));
    assert!(!rendered.contains('\r'));
    assert!(!rendered.contains("toolCallId"));
    assert_eq!(event, original);
}
async fn key(app: &mut TuiApp, code: KeyCode) {
    app.handle_input(KeyEvent::new(code, KeyModifiers::NONE))
        .await
        .unwrap();
}
#[tokio::test]
async fn activity_details_keyboard_scroll_is_explicit_read_only_and_preserves_the_draft() {
    let client = Arc::new(MockGatewayClient::new());
    let mut app = TuiApp::new_with_gateway_client(client.clone());
    app.session_id = Some("session-1".into());
    app.session_activity.latest = Some(snapshot());
    app.input_buffer = "unfinished draft".into();
    app.cursor_index = 5;
    assert!(app.session_activity.details.is_none());
    key(&mut app, KeyCode::F(10)).await;
    assert!(app.uses_transient_fullscreen_surface());
    key(&mut app, KeyCode::F(8)).await;
    key(&mut app, KeyCode::F(9)).await;
    assert!(app.pending_user_action.is_none());
    assert!(app.session_activity.picker.is_none());
    key(&mut app, KeyCode::PageDown).await;
    assert!(app.session_activity.details.as_ref().unwrap().scroll > 0);
    key(&mut app, KeyCode::PageUp).await;
    assert_eq!(app.session_activity.details.as_ref().unwrap().scroll, 0);
    key(&mut app, KeyCode::End).await;
    let mut terminal = Terminal::new(TestBackend::new(100, 12)).unwrap();
    terminal
        .draw(|frame| app.render_session_activity_details(frame, frame.area()))
        .unwrap();
    let rendered = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    assert!(rendered.contains("Child plan final marker"));
    assert!(rendered.contains("PgUp/PgDn"));
    app.handle_input(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL))
        .await
        .unwrap();
    app.handle_paste("ignored readonly paste".into());
    key(&mut app, KeyCode::Esc).await;
    assert!(app.session_activity.details.is_none());
    assert!(!app.uses_transient_fullscreen_surface());
    assert_eq!(
        (app.input_buffer.as_str(), app.cursor_index),
        ("unfinished draft", 5)
    );
    let state = client.state.lock().unwrap();
    assert!(state.activity_cancellations.is_empty());
    assert!(state.activity_responses.is_empty());
    assert!(state.sent_requests.is_empty());
}
#[tokio::test]
async fn activity_details_borrows_live_snapshot_updates_and_labels_retained_observation_errors() {
    let client = Arc::new(MockGatewayClient::new());
    let mut app = TuiApp::new_with_gateway_client(client);
    app.session_id = Some("session-1".into());
    app.session_activity.latest = Some(snapshot());
    key(&mut app, KeyCode::F(10)).await;
    app.session_activity
        .latest
        .as_mut()
        .unwrap()
        .activity
        .messages[0] = message("Fresh backend message");
    app.session_activity.latest.as_mut().unwrap().cursor.offset += 1;
    let mut terminal = Terminal::new(TestBackend::new(100, 16)).unwrap();
    terminal
        .draw(|frame| app.render_session_activity_details(frame, frame.area()))
        .unwrap();
    let rendered = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    assert!(rendered.contains("Fresh backend message"));
    let retained = detail_lines(
        app.session_activity.latest.as_ref().unwrap(),
        Some("Connection lost"),
        100,
    )
    .iter()
    .map(Line::to_string)
    .collect::<Vec<_>>()
    .join("\n");
    assert!(retained.contains("Showing the last received snapshot"));
}
