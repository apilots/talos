use super::*;

#[tokio::test]
async fn test_get_active_turn_handler_returns_active_state() {
    let state = state_with_events(vec![events::turn_started("turn-1")]).await;
    let payload: Value = shared_get(
        &state,
        "/v1/sessions/mock-session/active-turn",
        rpc_test_params!(
            get_active_turn,
            talos_types::SessionActiveTurnRequest {
                session_id: "mock-session".into()
            }
        ),
    )
    .await;
    assert_eq!(payload["activeTurn"]["state"], "running");
    assert_eq!(payload["activeTurn"]["identity"]["turnId"], "turn-1");
    assert_eq!(
        payload["activeTurn"]["lastEventId"],
        "ev_00000000000000000001"
    );
}

#[tokio::test]
async fn test_get_active_turn_handler_returns_waiting_state_without_a_second_action_dto() {
    let state = state_with_events(vec![
        events::turn_started("turn-dynamic"),
        CanonicalAgentEvent {
            identity: AgentTurnRef::new("mock-session", "turn-dynamic"),
            sequence: 2,
            occurred_at: 125,
            payload: CanonicalAgentEventPayload::WaitingForInput(
                talos_agent_api::AgentPendingInput::Message {
                    action_id: "action-dynamic".into(),
                    prompt: "Continue?".into(),
                },
            ),
        },
    ])
    .await;
    let payload: Value = shared_get(
        &state,
        "/v1/sessions/mock-session/active-turn",
        rpc_test_params!(
            get_active_turn,
            talos_types::SessionActiveTurnRequest {
                session_id: "mock-session".into()
            }
        ),
    )
    .await;
    assert_eq!(payload["activeTurn"]["state"], "waitingForInput");
    assert_eq!(payload["activeTurn"]["pendingInput"]["type"], "message");
    assert_eq!(payload["activeTurn"]["lastSequence"], 2);
    assert!(payload["activeTurn"].get("pendingUserAction").is_none());
}

#[tokio::test]
async fn test_interrupt_turn_handler_returns_success() {
    let started = Arc::new(tokio::sync::Notify::new());
    let (state, execution_store) = state_with_store(TestStateConfig {
        held_turn: Some(started.clone()),
        ..Default::default()
    })
    .await;
    let app = test_router(state);
    let response = post_json(
        app.clone(),
        "/v1/turns/start",
        serde_json::json!({
            "sessionId": "mock-session",
            "input": { "content": [{ "type": "text", "text": "Run until cancelled" }] }
        })
        .to_string(),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let response: Value = response_json(response).await;
    let turn_id = response["data"]["turnId"].as_str().unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), started.notified())
        .await
        .expect("the admitted Provider must be running before interruption");

    let response = post_json(
        app,
        "/v1/turns/interrupt",
        serde_json::json!({
            "identity": { "sessionId": "mock-session", "turnId": turn_id }
        })
        .to_string(),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let data: talos_agent_api::InterruptTurnResponse = response_success_json(response).await;
    assert_eq!(data.identity, AgentTurnRef::new("mock-session", turn_id));
    assert_eq!(
        data.outcome,
        talos_agent_api::AgentInterruptOutcome::Cancelled
    );
    assert!(execution_store
        .get_agent_active_turn("mock-session")
        .await
        .unwrap()
        .is_none());
    let events = execution_store
        .list_agent_events_after("mock-session", None, 100)
        .await
        .unwrap();
    let terminal = events
        .iter()
        .filter(|event| event.event.payload.is_terminal())
        .collect::<Vec<_>>();
    assert!(
        matches!(terminal.as_slice(), [event] if matches!(&event.event.payload,
            CanonicalAgentEventPayload::TurnFailed(failed) if failed.error.code == talos_error::ErrorCode::Cancelled
        ))
    );
}
