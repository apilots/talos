use super::*;

#[tokio::test]
async fn test_get_active_turn_handler_returns_active_state() {
    let event_store = Arc::new(RecordingAgentExecutionStore::default());
    event_store.append_event(talos_agent_api::AgentEvent {
        identity: AgentTurnRef::new("mock-session", "turn-1"),
        sequence: 1,
        occurred_at: 123,
        payload: talos_agent_api::AgentEventPayload::TurnStarted(
            talos_agent_api::AgentTurnStarted {},
        ),
    });
    event_store.set_active_turn(AgentActiveTurnRecord {
        identity: AgentTurnRef::new("mock-session", "turn-1"),
        initial_message_id: Some("msg-1".to_string()),
        state: ActiveTurnState::Running,
        cancellation_requested: false,
        last_event_seq: 1,
        current_action_id: None,
        updated_at: 123,
    });
    let state = test_state_with_event_store(false, event_store).await;
    let app = Router::new()
        .route(
            "/v1/sessions/:session_id/active-turn",
            get(get_active_turn_handler),
        )
        .layer(axum::Extension(test_auth()))
        .with_state(state);

    let resp = app
        .oneshot(
            Request::builder()
                .uri("/v1/sessions/mock-session/active-turn")
                .body(Body::empty())
                .expect("request should build"),
        )
        .await
        .expect("request should succeed");

    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .expect("active turn body should be readable");
    let payload: Value = serde_json::from_slice(&body).expect("payload should be valid json");
    assert_eq!(payload["status"], "success");
    assert_eq!(payload["data"]["activeTurn"]["state"], "running");
    assert_eq!(
        payload["data"]["activeTurn"]["identity"]["turnId"],
        "turn-1"
    );
    assert_eq!(
        payload["data"]["activeTurn"]["lastEventId"],
        "ev_00000000000000000001"
    );
}

#[tokio::test]
async fn test_get_active_turn_handler_returns_waiting_state_without_a_second_action_dto() {
    let event_store = Arc::new(RecordingAgentExecutionStore::default());
    for (sequence, payload) in [
        (
            1,
            talos_agent_api::AgentEventPayload::TurnStarted(talos_agent_api::AgentTurnStarted {}),
        ),
        (
            2,
            talos_agent_api::AgentEventPayload::WaitingForInput(
                talos_agent_api::AgentPendingInput::Message {
                    action_id: "action-dynamic".into(),
                    prompt: "Continue?".into(),
                },
            ),
        ),
    ] {
        event_store.append_event(talos_agent_api::AgentEvent {
            identity: AgentTurnRef::new("mock-session", "turn-dynamic"),
            sequence,
            occurred_at: 125,
            payload,
        });
    }
    event_store.set_active_turn(AgentActiveTurnRecord {
        identity: AgentTurnRef::new("mock-session", "turn-dynamic"),
        initial_message_id: Some("msg-dynamic".to_string()),
        state: ActiveTurnState::WaitingForInput,
        cancellation_requested: false,
        last_event_seq: 2,
        current_action_id: Some("action-dynamic".to_string()),
        updated_at: 125,
    });
    let state = test_state_with_event_store(false, event_store).await;
    let app = Router::new()
        .route(
            "/v1/sessions/:session_id/active-turn",
            get(get_active_turn_handler),
        )
        .layer(axum::Extension(test_auth()))
        .with_state(state);

    let resp = app
        .oneshot(
            Request::builder()
                .uri("/v1/sessions/mock-session/active-turn")
                .body(Body::empty())
                .expect("request should build"),
        )
        .await
        .expect("request should succeed");

    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .expect("active turn body should be readable");
    let payload: Value = serde_json::from_slice(&body).expect("payload should be valid json");
    assert_eq!(payload["status"], "success");
    assert_eq!(payload["data"]["activeTurn"]["state"], "waitingForInput");
    assert_eq!(
        payload["data"]["activeTurn"]["pendingInput"]["type"],
        "message"
    );
    assert_eq!(payload["data"]["activeTurn"]["lastSequence"], 2);
    assert!(payload["data"]["activeTurn"]
        .get("pendingUserAction")
        .is_none());
}

#[tokio::test]
async fn test_interrupt_turn_handler_returns_success() {
    let execution_store = test_agent_execution_store().await;
    let started = Arc::new(tokio::sync::Notify::new());
    let state = build_test_state_with_stores(
        TestStateConfig {
            event_store: execution_store.clone(),
            base_config: test_config(),
            auth_disabled: false,
            lifecycle: Arc::new(ServerLifecycle::new()),
            config_store: None,
            worker_fixture: None,
            held_turn: Some(started.clone()),
        },
        execution_store.clone(),
        Arc::new(MockProjectStore::new()),
        Some(execution_store.clone()),
    )
    .await;
    let app = Router::new()
        .route("/v1/turns/start", post(start_turn_handler))
        .route("/v1/turns/interrupt", post(interrupt_turn_handler))
        .layer(axum::Extension(test_auth()))
        .with_state(state);
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/turns/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "sessionId": "mock-session",
                        "input": { "content": [{ "type": "text", "text": "Run until cancelled" }] }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let response: Value = serde_json::from_slice(&body).unwrap();
    let turn_id = response["data"]["turnId"].as_str().unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), started.notified())
        .await
        .expect("the admitted Provider must be running before interruption");

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/turns/interrupt")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "identity": { "sessionId": "mock-session", "turnId": turn_id }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let response: talos_types::ApiResponse<talos_agent_api::InterruptTurnResponse> =
        serde_json::from_slice(&body).unwrap();
    let data = expect_success(response);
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
        .filter(|event| event.payload.is_terminal())
        .collect::<Vec<_>>();
    assert!(
        matches!(terminal.as_slice(), [event] if matches!(&event.payload,
            CanonicalAgentEventPayload::TurnFailed(failed) if failed.error.code == talos_error::ErrorCode::Cancelled
        ))
    );
}
