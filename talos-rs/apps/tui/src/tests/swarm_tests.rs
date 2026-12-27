use super::*;
use talos_types::swarm::{
    MemberRole, OwnerAction, PlanMember, Revision, SwarmPlan, TaskSnapshot, TaskStatus,
};

fn connected(native: bool) -> (TuiApp, Arc<MockGatewayClient>) {
    let client = Arc::new(MockGatewayClient::new());
    client.state.lock().unwrap().swarm = Some(TaskSnapshot {
        task_id: "team-1".into(),
        objective: "Verify release".into(),
        revision: Revision {
            objective_revision: 2,
            plan_revision: 4,
        },
        status: TaskStatus::PendingConfirmation,
        plan: SwarmPlan {
            members: vec![PlanMember {
                member_id: "reviewer".into(),
                name: "Reviewer".into(),
                responsibility: "Review the build".into(),
                role: MemberRole::Verifier,
                depends_on: vec!["builder".into()],
            }],
            success_criteria: vec!["All checks pass".into()],
            cost_warning: "Uses additional tokens".into(),
        },
        progress: vec![],
        reservations: vec![],
        latest_seq: 0,
    });
    let mut app = TuiApp::new_with_gateway_client(client.clone());
    app.session_id = Some("sess-test".into());
    app.native_session = native;
    (app, client)
}

async fn enter(app: &mut TuiApp, text: &str) {
    for ch in text.chars() {
        press(app, KeyCode::Char(ch)).await;
    }
    press(app, KeyCode::Enter).await;
}

#[tokio::test]
async fn start_previews_once_and_confirms_only_the_displayed_revision() {
    for native in [false, true] {
        let (mut app, client) = connected(native);
        enter(&mut app, "/swarm Verify release").await;
        if native {
            press(&mut app, KeyCode::Enter).await;
            assert!(client.state.lock().unwrap().swarm_starts.is_empty());
            assert!(app.pending_stream_connect.is_none());
            press(&mut app, KeyCode::Char('t')).await;
        }
        let text = app
            .render_runtime
            .interactive_projection_lines()
            .into_iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        for part in [
            "team-1",
            "Review the build",
            "after builder",
            "All checks pass",
            "Uses additional tokens",
            "Ctrl+Y",
        ] {
            assert!(text.contains(part), "{text}");
        }
        {
            let mut state = client.state.lock().unwrap();
            assert_eq!(state.swarm_starts.len(), 1);
            assert_eq!(state.swarm_starts[0].objective, "Verify release");
            assert_eq!(state.swarm_starts[0].session_id, "sess-test");
            assert!(state.swarm_decisions.is_empty());
            state.swarm.as_mut().unwrap().revision.plan_revision += 1;
        }
        press_with(&mut app, KeyCode::Char('y'), KeyModifiers::CONTROL).await;
        press_with(&mut app, KeyCode::Char('y'), KeyModifiers::CONTROL).await;
        let state = client.state.lock().unwrap();
        assert!(state.sent_requests.is_empty());
        assert!(app.pending_stream_connect.is_none());
        assert_eq!(state.swarm_decisions.len(), 1);
        let decision = &state.swarm_decisions[0].decision;
        assert_eq!(decision.task_id, "team-1");
        assert_eq!(decision.action, OwnerAction::Confirm);
        assert_eq!(
            decision.expected_revision,
            Revision {
                objective_revision: 2,
                plan_revision: 4
            }
        );
    }
}

#[tokio::test]
async fn provider_choice_or_unavailable_swarm_sends_one_literal_turn() {
    for enabled in [true, false] {
        let (mut app, client) = connected(true);
        app.initialize_session().await;
        app.session_id = Some("sess-test".into());
        app.native_session = true;
        app.ensure_session_subscription().await;
        if !enabled {
            client.state.lock().unwrap().swarm = None;
        }
        let text = "/swarm Verify  release";
        enter(&mut app, text).await;
        if enabled {
            press(&mut app, KeyCode::Char('p')).await;
        }
        let _stream = app
            .pending_stream_connect
            .take()
            .unwrap()
            .recv()
            .await
            .unwrap()
            .unwrap();
        let state = client.state.lock().unwrap();
        assert_eq!(state.sent_requests.len(), 1);
        assert_eq!(
            state.sent_requests[0].input.content,
            vec![AgentUserContent::Text { text: text.into() }]
        );
        assert!(state.swarm_starts.is_empty());
    }
}

#[tokio::test]
async fn empty_objective_and_cancel_never_submit_and_history_stays_literal() {
    for native in [false, true] {
        let (mut app, client) = connected(native);
        enter(&mut app, "/swarm").await;
        if native {
            press(&mut app, KeyCode::Esc).await;
            assert!(app.input_buffer.is_empty());
            enter(&mut app, "/swarm").await;
            press(&mut app, KeyCode::Char('t')).await;
        }
        assert_eq!(app.input_buffer, "/swarm ");
        press(&mut app, KeyCode::Esc).await;
        assert!(app.input_buffer.is_empty());
        assert!(app.pending_stream_connect.is_none());
        app.add_message_to_history("/swarm Verify release".into());
        app.navigate_message_history(-1);
        assert!(!app.is_swarm_input());
        assert!(client.state.lock().unwrap().swarm_starts.is_empty());
    }
}

#[tokio::test]
async fn review_existing_plan_can_reject_without_starting_another_task() {
    let (mut app, client) = connected(false);
    enter(&mut app, "/swarms team-1").await;
    press_with(&mut app, KeyCode::Char('n'), KeyModifiers::CONTROL).await;
    let state = client.state.lock().unwrap();
    assert!(state.swarm_starts.is_empty());
    assert_eq!(
        state.swarm_decisions[0].decision.action,
        OwnerAction::Reject
    );
}

#[tokio::test]
async fn reopening_active_task_reads_board_and_only_allows_cancel() {
    let (mut app, client) = connected(false);
    {
        let mut state = client.state.lock().unwrap();
        let task = state.swarm.as_mut().unwrap();
        task.status = TaskStatus::Active;
        task.latest_seq = 1;
    }
    enter(&mut app, "/swarms team-1").await;
    assert!(app
        .render_runtime
        .interactive_projection_lines()
        .iter()
        .any(|line| line.plain_text().contains("Checks passed")));
    press_with(&mut app, KeyCode::Char('y'), KeyModifiers::CONTROL).await;
    press_with(&mut app, KeyCode::Char('n'), KeyModifiers::CONTROL).await;
    let state = client.state.lock().unwrap();
    assert_eq!(state.swarm_decisions.len(), 1);
    assert_eq!(
        state.swarm_decisions[0].decision.action,
        OwnerAction::Cancel
    );
}

#[tokio::test]
async fn talos_retry_preserves_request_id_without_native_fallback() {
    let (mut app, client) = connected(true);
    client.state.lock().unwrap().next_swarm_start_error = Some(talos_error::TalosError::new(
        talos_error::ErrorCode::Timeout,
        "Lost response",
    ));
    enter(&mut app, "/swarm Verify release").await;
    press(&mut app, KeyCode::Char('t')).await;
    assert_eq!(app.input_buffer, "/swarm Verify release");
    press(&mut app, KeyCode::Enter).await;
    assert!(app.input_buffer.is_empty());
    assert!(app.pending_stream_connect.is_none());
    let state = client.state.lock().unwrap();
    assert_eq!(state.swarm_starts.len(), 2);
    assert_eq!(state.swarm_starts[0], state.swarm_starts[1]);
}

#[tokio::test]
async fn empty_prompt_can_be_completed_and_review_dismissed_without_a_decision() {
    let (mut app, client) = connected(true);
    enter(&mut app, "/swarm").await;
    press(&mut app, KeyCode::Char('t')).await;
    enter(&mut app, "Verify release").await;
    press(&mut app, KeyCode::Esc).await;
    press_with(&mut app, KeyCode::Char('y'), KeyModifiers::CONTROL).await;
    let state = client.state.lock().unwrap();
    assert_eq!(state.swarm_starts.len(), 1);
    assert_eq!(state.swarm_starts[0].objective, "Verify release");
    assert!(state.swarm_decisions.is_empty());
    assert!(state.sent_requests.is_empty());
}
