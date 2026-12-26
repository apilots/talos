use super::*;
use crate::{wait_for_session_automation, GatewayClient};
use std::time::Duration;

async fn observed_active(client: &MockGatewayClient) {
    tokio::time::timeout(Duration::from_secs(1), async {
        while client.state.lock().unwrap().automation_reads == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("foreground observer should read the active definition");
}
async fn invalidate(client: &MockGatewayClient) {
    let senders = client
        .state
        .lock()
        .unwrap()
        .message_queue_subscribers
        .clone();
    for sender in senders {
        sender
            .send(crate::client::SessionEvent::AutomationChanged(
                AutomationChangedNotification {
                    session_id: "sess-test".into(),
                },
            ))
            .await
            .unwrap();
    }
}
#[tokio::test]
async fn foreground_preserves_admitted_work_after_goal_pause_or_loop_stop() {
    for mode in [AutomationMode::Goal, AutomationMode::Loop] {
        let client = Arc::new(MockGatewayClient::new());
        let (object, origin) = match mode {
            AutomationMode::Goal => (
                AutomationObjectRef::Goal {
                    goal_id: "goal-1".into(),
                },
                AutomationTurnOrigin::Goal {
                    goal_id: "goal-1".into(),
                    objective_revision: 4,
                },
            ),
            AutomationMode::Loop => (
                AutomationObjectRef::Loop {
                    loop_id: "loop-1".into(),
                },
                AutomationTurnOrigin::Loop {
                    loop_id: "loop-1".into(),
                    occurrence_id: "occurrence".into(),
                    config_revision: 3,
                },
            ),
        };
        {
            let mut state = client.state.lock().unwrap();
            state.automation = Some(snapshot(mode));
            state.active_turn_id = Some("running-1".into());
            state.active_input_origin = Some(AutomationInputOrigin {
                message_id: "input".into(),
                origin,
            });
        }
        let observer = tokio::spawn(wait_for_session_automation(
            client.clone(),
            "sess-test".into(),
            object,
        ));
        observed_active(&client).await;
        {
            let mut state = client.state.lock().unwrap();
            let automation = state.automation.as_mut().unwrap();
            match mode {
                AutomationMode::Goal => {
                    automation.goal.as_mut().unwrap().status = GoalStatus::Paused
                }
                AutomationMode::Loop => automation.loops[0].status = LoopStatus::Stopped,
            }
        }
        invalidate(&client).await;
        tokio::time::timeout(Duration::from_secs(1), async {
            while client.state.lock().unwrap().automation_reads < 2 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(!observer.is_finished());
        assert_eq!(client.state.lock().unwrap().shutdown_calls, 0);
        client.state.lock().unwrap().active_turn_id = None;
        invalidate(&client).await;
        tokio::time::timeout(Duration::from_secs(1), observer)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        client.shutdown().await.unwrap();
        assert_eq!(client.state.lock().unwrap().shutdown_calls, 1);
        assert!(client.state.lock().unwrap().automation_requests.is_empty());
    }
}
#[tokio::test]
async fn foreground_tracks_exact_loop_id_among_identical_prompts() {
    let client = Arc::new(MockGatewayClient::new());
    let mut state = snapshot(AutomationMode::Loop);
    let mut other = loop_fixture();
    other.id = "other-loop".into();
    state.loops.push(other);
    let mut independent = loop_fixture();
    independent.id = "keeps-running".into();
    state.loops.push(independent);
    client.state.lock().unwrap().automation = Some(state);
    let observer = tokio::spawn(wait_for_session_automation(
        client.clone(),
        "sess-test".into(),
        AutomationObjectRef::Loop {
            loop_id: "loop-1".into(),
        },
    ));
    observed_active(&client).await;
    client
        .state
        .lock()
        .unwrap()
        .automation
        .as_mut()
        .unwrap()
        .loops[1]
        .status = LoopStatus::Stopped;
    invalidate(&client).await;
    tokio::task::yield_now().await;
    assert!(!observer.is_finished());
    client
        .state
        .lock()
        .unwrap()
        .automation
        .as_mut()
        .unwrap()
        .loops[0]
        .status = LoopStatus::Stopped;
    invalidate(&client).await;
    tokio::time::timeout(Duration::from_secs(1), observer)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(client.state.lock().unwrap().automation_requests.is_empty());
}
#[tokio::test]
async fn terminal_before_subscription_does_not_require_another_notification() {
    let client = Arc::new(MockGatewayClient::new());
    let mut state = snapshot(AutomationMode::Goal);
    state.goal.as_mut().unwrap().status = GoalStatus::Complete;
    client.state.lock().unwrap().automation = Some(state);
    tokio::time::timeout(
        Duration::from_secs(1),
        wait_for_session_automation(
            client.clone(),
            "sess-test".into(),
            AutomationObjectRef::Goal {
                goal_id: "goal-1".into(),
            },
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        client.state.lock().unwrap().message_queue_subscribers.len(),
        1
    );
    assert_eq!(client.state.lock().unwrap().automation_reads, 1);
}
#[tokio::test]
async fn saved_state_change_from_another_process_is_observed_without_scheduling_work() {
    let client = Arc::new(MockGatewayClient::new());
    client.state.lock().unwrap().automation = Some(snapshot(AutomationMode::Goal));
    let observer = tokio::spawn(wait_for_session_automation(
        client.clone(),
        "sess-test".into(),
        AutomationObjectRef::Goal {
            goal_id: "goal-1".into(),
        },
    ));
    observed_active(&client).await;
    // Model a management process that commits the same DB but cannot publish on
    // this observer's process-local subscription channel.
    client
        .state
        .lock()
        .unwrap()
        .automation
        .as_mut()
        .unwrap()
        .goal
        .as_mut()
        .unwrap()
        .status = GoalStatus::Paused;
    tokio::time::timeout(Duration::from_secs(3), observer)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(client.state.lock().unwrap().automation_reads >= 2);
    assert!(client.state.lock().unwrap().automation_requests.is_empty());
}

#[tokio::test]
async fn local_skill_receipt_drives_only_its_accepted_turn_and_stops_at_switch_or_shutdown() {
    for mode in [AutomationMode::Goal, AutomationMode::Loop] {
        let mut state = snapshot(mode);
        state.loops.push(SessionLoop {
            id: "unrelated".into(),
            ..loop_fixture()
        });
        let (mut app, client) = connected(Some(state)).await;
        let object = match mode {
            AutomationMode::Goal => AutomationObjectRef::Goal {
                goal_id: "goal-1".into(),
            },
            AutomationMode::Loop => AutomationObjectRef::Loop {
                loop_id: "loop-1".into(),
            },
        };
        let identity = AgentTurnRef::new("sess-test", "turn-test");
        let mut result = AgentToolResult {
            metrics: None,
            tool_name: "automation".into(),
            call_id: "create".into(),
            content: vec![TalosContentItem::Json {
                value:
                    serde_json::json!({"effect":"applied","createdObject":object,"truncated":true})
                        .into(),
            }],
            is_error: false,
        };
        // Replayed events and snapshot reads alone cannot take ownership.
        app.foreground_automation.observe_result(&identity, &result);
        app.refresh_automation().await;
        finish_round(&mut app).await;
        app.handle_automation_command(&format!("/{} do work", mode.skill_name()))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            while app.foreground_automation.accepted.is_none() {
                tokio::task::yield_now().await;
                app.poll_stream_connect().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(app.foreground_automation.accepted.as_ref(), Some(&identity));
        app.foreground_automation
            .observe_result(&AgentTurnRef::new("other", "created"), &result);
        app.foreground_automation
            .observe_result(&AgentTurnRef::new("sess-test", "stale"), &result);
        result.is_error = true;
        app.foreground_automation.observe_result(&identity, &result);
        result.is_error = false;
        result.tool_name = "bash".into();
        app.foreground_automation.observe_result(&identity, &result);
        finish_round(&mut app).await;
        assert!(client.state.lock().unwrap().advances.is_empty());
        result.tool_name = "automation".into();
        let event = crate::test_support::timeline_event(
            "sess-test",
            3,
            AgentEventPayload::MessageBlockCompleted(AgentMessageBlockCompleted {
                message_id: "registration".into(),
                block: AgentMessageBlock {
                    block_id: "result".into(),
                    status: AgentMessageBlockStatus::Completed,
                    content: AgentMessageBlockContent::ToolResult(result),
                    started_at: 1,
                    completed_at: Some(2),
                },
            }),
        );
        app.handle_stream_event(event.clone());
        app.handle_stream_event(event);
        finish_round(&mut app).await;
        assert_eq!(
            client.state.lock().unwrap().advances,
            vec![("sess-test".into(), object)]
        );
        app.session_id = Some("other".into());
        finish_round(&mut app).await;
        app.session_id = Some("sess-test".into());
        app.shutdown_in_progress = true;
        finish_round(&mut app).await;
        assert_eq!(client.state.lock().unwrap().advances.len(), 1);
    }
}

#[tokio::test]
async fn only_successfully_resumed_goal_gets_foreground_progression() {
    let mut state = snapshot(AutomationMode::Goal);
    state.goal.as_mut().unwrap().status = GoalStatus::Paused;
    let (mut app, client) = connected(Some(state)).await;
    let resume = |id: &str| AutomationAction::Goal {
        action: GoalAction::Resume { goal_id: id.into() },
    };
    assert!(app.apply_automation_action(resume("other")).await.is_err());
    finish_round(&mut app).await;
    assert!(client.state.lock().unwrap().advances.is_empty());
    app.apply_automation_action(resume("goal-1")).await.unwrap();
    finish_round(&mut app).await;
    assert_eq!(
        client.state.lock().unwrap().advances,
        vec![(
            "sess-test".into(),
            AutomationObjectRef::Goal {
                goal_id: "goal-1".into()
            }
        )]
    );
}

async fn finish_round(app: &mut TuiApp) {
    tokio::time::timeout(Duration::from_secs(2), async {
        app.advance_foreground_tasks().await;
        while app.foreground_automation.pending_round() {
            tokio::task::yield_now().await;
            app.advance_foreground_tasks().await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn foreground_tick_does_not_wait_or_duplicate_and_reports_failures() {
    use talos_error::{ErrorCode, TalosError};
    let (mut app, client) = connected(Some(snapshot(AutomationMode::Goal))).await;
    let gate = Arc::new(tokio::sync::Notify::new());
    client.state.lock().unwrap().advance_gate = Some(gate.clone());
    client.state.lock().unwrap().advance_error =
        Some(TalosError::new(ErrorCode::ServiceUnavailable, "busy"));
    app.foreground_automation.register(
        "sess-test".into(),
        AutomationObjectRef::Goal {
            goal_id: "goal-1".into(),
        },
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        app.on_tick().await;
        while client.state.lock().unwrap().advances.is_empty() {
            tokio::task::yield_now().await;
        }
        app.on_tick().await;
    })
    .await
    .unwrap();
    assert_eq!(client.state.lock().unwrap().advances.len(), 1);
    gate.notify_one();
    finish_round(&mut app).await;
    assert!(text(&app).contains("Retrying foreground automation"));
    client.state.lock().unwrap().advance_gate = None;
    client.state.lock().unwrap().advance_error = Some(TalosError::authorization_denied());
    app.foreground_automation.retry_now();
    finish_round(&mut app).await;
    app.refresh_automation().await;
    assert!(text(&app).contains("Foreground automation stopped"));
    app.foreground_automation.retry_now();
    finish_round(&mut app).await;
    assert_eq!(client.state.lock().unwrap().advances.len(), 2);
}

#[tokio::test]
async fn queued_skill_requires_the_local_add_receipt_even_after_immediate_dispatch() {
    for mode in [AutomationMode::Goal, AutomationMode::Loop] {
        let (mut app, client) = connected(Some(snapshot(mode))).await;
        app.in_flight = true;
        app.active_message = Some("ordinary running turn".into());
        let command = format!("/{} do work", mode.skill_name());
        let identity = AgentTurnRef::new("sess-test", "registration");
        app.handle_automation_command(&command).await.unwrap();
        assert_eq!(app.message_queue.messages[0].id, "q1");
        app.selected_queue_message = Some(0);
        app.delete_selected_queued_message().await;
        assert!(!app.foreground_automation.accept_queued(&identity, "q1"));
        client.state.lock().unwrap().dispatch_on_add = mode == AutomationMode::Goal;
        app.handle_automation_command(&command).await.unwrap();
        if mode == AutomationMode::Loop {
            app.selected_queue_message = Some(0);
            app.begin_selected_queue_edit();
            assert!(app.update_queued_message_text("edited".into()).await);
        } else {
            assert!(app.message_queue.messages.is_empty());
        }
        app.refresh_automation().await;
        finish_round(&mut app).await;
        assert!(client.state.lock().unwrap().advances.is_empty());
        assert!(!app
            .foreground_automation
            .accept_queued(&identity, "foreign"));
        assert!(!app
            .foreground_automation
            .accept_queued(&AgentTurnRef::new("other", "registration"), "q2"));
        assert!(app.foreground_automation.accept_queued(&identity, "q2"));
        assert!(!app.foreground_automation.accept_queued(&identity, "q2"));
        let object = match mode {
            AutomationMode::Goal => AutomationObjectRef::Goal {
                goal_id: "goal-1".into(),
            },
            AutomationMode::Loop => AutomationObjectRef::Loop {
                loop_id: "loop-1".into(),
            },
        };
        let result = AgentToolResult {
            metrics: None,
            tool_name: "automation".into(),
            call_id: "create".into(),
            content: vec![TalosContentItem::Json {
                value: serde_json::json!({"effect":"applied","createdObject":object}).into(),
            }],
            is_error: false,
        };
        app.foreground_automation.observe_result(&identity, &result);
        app.foreground_automation.observe_result(&identity, &result);
        finish_round(&mut app).await;
        assert_eq!(
            client.state.lock().unwrap().advances,
            vec![("sess-test".into(), object)]
        );
    }
}
