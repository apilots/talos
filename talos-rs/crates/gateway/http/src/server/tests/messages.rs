use super::*;

#[tokio::test]
async fn test_start_turn_handler_reuses_idempotent_response() {
    let (state, _event_store, journal) = state_with_journal(Default::default()).await;
    let mut events = state.event_service.subscribe_live_events();
    let app = test_router(state);
    let body = serde_json::json!({
        "sessionId": "mock-session",
        "input": { "content": [{ "type": "text", "text": "hello" }] },
        "projectId": null,
        "currentDirectory": null,
        "clientRequestId": "idem-1"
    })
    .to_string();

    let first = post_json(app.clone(), "/v1/turns/start", body.clone(), Some("idem-1")).await;
    assert_eq!(first.status(), StatusCode::ACCEPTED);
    let first_body = axum::body::to_bytes(first.into_body(), usize::MAX)
        .await
        .expect("first body should be readable");
    let first_payload: Value =
        serde_json::from_slice(&first_body).expect("first payload should be json");

    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let event = events
                .recv()
                .await
                .expect("turn events should remain available");
            if matches!(
                event.event.agent_event().expect("Agent fixture").payload,
                talos_agent_api::AgentEventPayload::TurnCompleted(_)
                    | talos_agent_api::AgentEventPayload::TurnFailed(_)
            ) {
                break;
            }
        }
    })
    .await
    .expect("the first turn must settle before checking idempotency");
    let identity = AgentTurnRef::new(
        "mock-session",
        first_payload["data"]["turnId"].as_str().unwrap(),
    );
    let recorded_before = journal.turn_events(&identity).await.unwrap();
    assert!(!recorded_before.is_empty());

    let second = post_json(app.clone(), "/v1/turns/start", body, Some("idem-1")).await;
    assert_eq!(second.status(), StatusCode::ACCEPTED);
    let second_body = axum::body::to_bytes(second.into_body(), usize::MAX)
        .await
        .expect("second body should be readable");
    let second_payload: Value =
        serde_json::from_slice(&second_body).expect("second payload should be json");

    assert_eq!(first_payload["status"], "success");
    assert_eq!(second_payload["status"], "success");
    assert_eq!(
        first_payload["data"]["turnId"],
        second_payload["data"]["turnId"]
    );
    assert_eq!(
        first_payload["data"]["messageId"],
        second_payload["data"]["messageId"]
    );
    assert_eq!(
        journal.turn_events(&identity).await.unwrap(),
        recorded_before
    );
}

#[tokio::test]
async fn test_start_turn_handler_accepts_shared_request() {
    let (state, _event_store, journal) = state_with_journal(Default::default()).await;
    let app = test_router(state);
    let body = serde_json::json!({
        "sessionId": "mock-session",
        "input": { "content": [{ "type": "text", "text": "hello" }] },
        "projectId": null,
        "currentDirectory": null,
        "clientRequestId": "idem-start-1"
    })
    .to_string();

    let response = post_json(app.clone(), "/v1/turns/start", body, Some("idem-start-1")).await;

    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let payload: Value = response_json(response).await;
    assert_eq!(payload["status"], "success");
    assert_eq!(payload["data"]["sessionId"], "mock-session");
    let message_id = payload["data"]["messageId"]
        .as_str()
        .expect("message_id should be a string");
    assert!(message_id.starts_with("msg_"));

    let turn_id = payload["data"]["turnId"].as_str().unwrap();
    let identity = AgentTurnRef::new("mock-session", turn_id);
    let recorded = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let recorded = journal.turn_events(&identity).await.unwrap();
            if recorded.iter().any(|event| matches!(&event.payload,
                CanonicalAgentEventPayload::MessageCompleted(message) if message.message_id == message_id)) {
                break recorded;
            }
            tokio::task::yield_now().await;
        }
    }).await.expect("accepted Turn should reach the execution journal");
    assert!(matches!(
        recorded[0].payload,
        CanonicalAgentEventPayload::TurnStarted(_)
    ));
}

#[tokio::test]
async fn test_start_turn_handler_rejects_empty_input_before_session_creation() {
    let state = test_state(false).await;
    let app = test_router(state);
    let body = serde_json::json!({
        "sessionId": "empty-input-session",
        "input": { "content": [] },
        "projectId": null,
        "currentDirectory": null,
        "clientRequestId": null
    })
    .to_string();

    let response = post_json(app, "/v1/turns/start", body, None).await;

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let response_body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body should be readable");
    let payload: Value = serde_json::from_slice(&response_body).expect("body should be json");
    assert_eq!(payload["status"], "error");
    assert_eq!(payload["error"]["code"], "invalidRequest");
}

#[tokio::test]
async fn test_start_turn_handler_rejects_idempotency_hash_conflict() {
    let state = test_state(false).await;
    let app = test_router(state);

    let first_body = serde_json::json!({
        "sessionId": "mock-session",
        "input": { "content": [{ "type": "text", "text": "hello" }] },
        "projectId": null,
        "currentDirectory": null,
        "clientRequestId": "idem-conflict"
    })
    .to_string();
    let second_body = serde_json::json!({
        "sessionId": "mock-session",
        "input": { "content": [{ "type": "text", "text": "different" }] },
        "projectId": null,
        "currentDirectory": null,
        "clientRequestId": "idem-conflict"
    })
    .to_string();

    let first = post_json(
        app.clone(),
        "/v1/turns/start",
        first_body,
        Some("idem-conflict"),
    )
    .await;
    assert_eq!(first.status(), StatusCode::ACCEPTED);

    let second = post_json(app, "/v1/turns/start", second_body, Some("idem-conflict")).await;

    assert_eq!(second.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn test_retry_turn_rejects_running_active_turn() {
    let execution_fixture = running_agent_events("mock-session", "turn-running").await;
    let state = build_test_state(TestStateConfig {
        execution_fixture: Some(execution_fixture),
        ..Default::default()
    })
    .await;
    let app = test_router(state);

    let resp = post_json(
        app,
        "/v1/turns/retry",
        serde_json::json!({
            "sessionId": "mock-session",
            "clientMessageId": "client-1",
            "retryOfMessageId": "msg-running",
            "input": {"content": [{"type": "text", "text": "retry"}]},
        })
        .to_string(),
        None,
    )
    .await;

    assert_eq!(resp.status(), StatusCode::CONFLICT);
    let payload: Value = response_json(resp).await;
    assert_eq!(payload["status"], "error");
    assert_eq!(payload["error"]["code"], "activeTurnRunning");
}

#[tokio::test]
async fn withdraw_steer_uses_saved_session_identity_and_replays_the_receipt() {
    let identity = AgentTurnRef::new("mock-session", "running");
    let (state, _, store) = state_with_journal(TestStateConfig {
        execution_fixture: Some(
            running_agent_events(&identity.session_id, &identity.turn_id).await,
        ),
        ..Default::default()
    })
    .await;
    let scope = store
        .session_scope(&identity.session_id)
        .await
        .unwrap()
        .unwrap();
    assert!(!scope.workspace.root.as_os_str().is_empty());
    let input = agent_protocol::completed_agent_user_input(
        &identity.turn_id,
        "steer",
        talos_agent_api::AgentUserInput {
            content: vec![talos_agent_api::AgentUserContent::Text {
                text: "later".into(),
            }],
        },
        11,
    )
    .unwrap();
    let command = agent_protocol::AgentExecutionCommand::Input {
        params: Box::new(agent_protocol::AgentInputParams {
            identity: identity.clone(),
            provider_kind: scope.provider_kind,
            bound_agent_id: None,
            command: None,
            agent_origin: None,
            session_input: None,
            input: input.clone(),
        }),
    };
    let mut checkpoint = store.checkpoint(&identity).await.unwrap().unwrap();
    checkpoint.last_sequence += 1;
    store
        .admit(
            &scope,
            &command,
            vec![CanonicalAgentEvent {
                identity: identity.clone(),
                sequence: checkpoint.last_sequence,
                occurred_at: 11,
                payload: CanonicalAgentEventPayload::SteeringSubmitted(input),
            }],
            &checkpoint,
        )
        .await
        .unwrap();
    let mut events = state.event_service.subscribe_live_events();
    let app = test_router(state);
    let body = serde_json::json!({"identity": identity, "messageId": "steer", "clientRequestId": "withdraw"}).to_string();
    let withdraw = || post_json(app.clone(), "/v1/turns/input/withdraw", body.clone(), None);
    let response = withdraw().await;
    let status = response.status();
    let payload: Value = response_json(response).await;
    assert_eq!(status, StatusCode::OK, "{payload}");
    assert_eq!(payload["data"]["outcome"], "withdrawn");
    assert_eq!(
        payload["data"]["revision"],
        events.try_recv().unwrap().event_seq
    );
    assert_eq!(response_json::<Value>(withdraw().await).await, payload);
    assert!(events.try_recv().is_err());
    assert!(store
        .pending_steering(&scope, &[identity.turn_id], i64::MAX)
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn submit_turn_input_handler_resumes_a_waiting_user_action() {
    let action = pending_dynamic_action("action-dynamic", "call-1", "Tool");
    let execution_fixture = waiting_agent_events("mock-session", "turn-dynamic", action).await;
    let state = build_test_state(TestStateConfig {
        execution_fixture: Some(execution_fixture),
        ..Default::default()
    })
    .await;
    let app = test_router(state);

    let response = post_json(
        app,
        "/v1/turns/input",
        serde_json::json!({
            "identity": {
                "sessionId": "mock-session",
                "turnId": "turn-dynamic"
            },
            "input": {
                "type": "userActionResponse",
                "actionId": "action-dynamic",
                "response": {
                    "type": "dynamicToolResult",
                    "response": { "output": "done", "success": true }
                }
            },
            "clientRequestId": "request-action"
        })
        .to_string(),
        None,
    )
    .await;

    let status = response.status();
    let payload: Value = response_json(response).await;
    assert_eq!(status, StatusCode::OK, "{payload}");
    assert_eq!(payload["status"], "success");
    assert_eq!(payload["data"]["requestId"], "request-action");
    assert_eq!(payload["data"]["identity"]["turnId"], "turn-dynamic");
    assert_eq!(payload["data"]["messageId"], "msg_action_action-dynamic");
}
