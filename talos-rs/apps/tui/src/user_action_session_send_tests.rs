use super::*;
use crate::test_support::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{backend::TestBackend, Terminal};
use talos_sdk::{SandboxApprovalParams, SandboxApprovalReason, SessionSendInput};

fn action(text: String) -> PendingActionState {
    PendingActionState::new(
        "turn".into(),
        PendingUserAction {
            action_id: "action".into(),
            call_id: "call".into(),
            item_id: None,
            state: UserActionState::Pending,
            params: UserActionParams::SandboxApproval(SandboxApprovalParams {
                tool_name: "session".into(),
                reason: SandboxApprovalReason::SessionCommunication,
                presentation: SandboxApprovalPresentation::SessionSend {
                    session_id: "exact-target".into(),
                    input: SessionSendInput::Text { text },
                },
                available_decisions: vec![
                    SandboxApprovalDecision::AllowOnce,
                    SandboxApprovalDecision::Deny,
                    SandboxApprovalDecision::Cancel,
                ],
            }),
        },
    )
}

fn screen(state: &PendingActionState, terminal: &mut Terminal<TestBackend>) -> Vec<String> {
    terminal
        .draw(|frame| state.render(frame, frame.area()))
        .unwrap();
    let buffer = terminal.backend().buffer();
    buffer
        .content
        .chunks(buffer.area.width as usize)
        .map(|row| row.iter().map(|cell| cell.symbol()).collect())
        .collect()
}

#[test]
fn long_session_send_scrolls_wrapped_content_with_fixed_decisions() {
    for (width, height) in [(44, 16), (80, 20)] {
        let text = format!(
            "BEGIN_MESSAGE\n{}\n{}\nEND_MESSAGE",
            "界".repeat(180),
            (0..50)
                .map(|index| format!("line {index:02} end"))
                .collect::<Vec<_>>()
                .join("\n")
        );
        let mut state = action(text);
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let first = screen(&state, &mut terminal);
        assert!(first.join("\n").contains("BEGIN_MESSAGE"));
        let decisions = ["Allow once", "Deny", "Cancel"].map(|label| {
            first
                .iter()
                .position(|row| row.contains(label))
                .expect("all decisions must remain visible")
        });
        assert!(decisions.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(!first.join("\n").contains("END_MESSAGE"));
        let mut seen = first.join("\n");
        for _ in 0..30 {
            state.scroll_content(1);
            let page = screen(&state, &mut terminal);
            seen.push_str(&page.join("\n"));
            for (label, row) in ["Allow once", "Deny", "Cancel"].into_iter().zip(decisions) {
                assert!(page[row].contains(label));
            }
        }
        assert!(screen(&state, &mut terminal)
            .join("\n")
            .contains("END_MESSAGE"));
        for index in 0..50 {
            assert!(
                seen.contains(&format!("line {index:02} end")),
                "scrolling must not skip any content line"
            );
        }
        state.scroll_content(i32::MIN);
        assert!(screen(&state, &mut terminal)
            .join("\n")
            .contains("BEGIN_MESSAGE"));
        state.move_selection(1);
        assert_eq!(
            state.confirm(),
            Some(UserActionResponse::SandboxApproval(
                SandboxApprovalDecision::Deny
            ))
        );
    }
}

#[test]
fn short_session_send_keeps_full_scope_and_tiny_viewport_cannot_approve() {
    let mut state = action("Short exact message".into());
    let mut terminal = Terminal::new(TestBackend::new(80, 20)).unwrap();
    let text = screen(&state, &mut terminal).join("\n");
    assert!(text.contains("Send to Session exact-target"));
    assert!(text.contains("Short exact message"));
    assert_eq!(
        state.confirm(),
        Some(UserActionResponse::SandboxApproval(
            SandboxApprovalDecision::AllowOnce
        ))
    );
    let mut tiny = Terminal::new(TestBackend::new(40, 5)).unwrap();
    screen(&state, &mut tiny);
    assert_eq!(state.confirm(), None);
}

#[tokio::test]
async fn session_send_page_keys_scroll_content_without_changing_decision() {
    let mut app = TuiApp::build(None);
    app.pending_user_action = Some(action(format!("BEGIN\n{}\nEND", "line\n".repeat(40))));
    let mut terminal = Terminal::new(TestBackend::new(80, 20)).unwrap();
    screen(app.pending_user_action.as_ref().unwrap(), &mut terminal);
    app.handle_input(KeyEvent::new(KeyCode::End, KeyModifiers::NONE))
        .await
        .unwrap();
    let state = app.pending_user_action.as_ref().unwrap();
    assert!(screen(state, &mut terminal).join("\n").contains("END"));
    assert_eq!(state.selected, 0);
    app.handle_input(KeyEvent::new(KeyCode::Home, KeyModifiers::NONE))
        .await
        .unwrap();
    assert!(
        screen(app.pending_user_action.as_ref().unwrap(), &mut terminal)
            .join("\n")
            .contains("BEGIN")
    );
}

#[test]
fn session_send_scope_displays_forward_reference() {
    assert_eq!(
        approval_scope(&SandboxApprovalPresentation::SessionSend {
            session_id: "target".into(),
            input: SessionSendInput::Forward {
                turn: talos_sdk::AgentTurnRef::new("source", "turn"),
                message_id: "message".into(),
            },
        }),
        "Send to Session target\nForward source/turn/message"
    );
}
