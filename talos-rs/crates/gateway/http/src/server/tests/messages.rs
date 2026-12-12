use super::*;

#[tokio::test]
async fn test_start_turn_handler_reuses_idempotent_response() {
    let event_store = test_agent_execution_store().await;
    let state = state_for_execution(event_store.clone(), None).await;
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
    let recorded_before = event_store
        .list_agent_events_after("mock-session", None, 100)
        .await
        .unwrap();

    let second = post_json(app, "/v1/turns/start", body, Some("idem-1")).await;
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
        event_store
            .list_agent_events_after("mock-session", None, 100)
            .await
            .unwrap(),
        recorded_before
    );
}

#[tokio::test]
async fn test_start_turn_handler_accepts_shared_request() {
    let event_store = test_agent_execution_store().await;
    let state = state_for_execution(event_store.clone(), None).await;
    let app = test_router(state);
    let body = serde_json::json!({
        "sessionId": "mock-session",
        "input": { "content": [{ "type": "text", "text": "hello" }] },
        "projectId": null,
        "currentDirectory": null,
        "clientRequestId": "idem-start-1"
    })
    .to_string();

    let response = post_json(app, "/v1/turns/start", body, Some("idem-start-1")).await;

    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let payload: Value = response_json(response).await;
    assert_eq!(payload["status"], "success");
    assert_eq!(payload["data"]["sessionId"], "mock-session");
    let message_id = payload["data"]["messageId"]
        .as_str()
        .expect("message_id should be a string");
    assert!(message_id.starts_with("msg_"));

    let recorded = tokio::time::timeout(std::time::Duration::from_secs(1), async {
        loop {
            let recorded = event_store
                .list_agent_events_after("mock-session", None, 100)
                .await
                .unwrap();
            if !recorded.is_empty() {
                break recorded;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("accepted Turn should reach the Timeline projection");
    assert!(matches!(
        recorded[0].event.payload,
        CanonicalAgentEventPayload::TurnStarted(_)
    ));
    assert!(recorded.iter().any(|record| matches!(
        &record.event.payload,
        CanonicalAgentEventPayload::MessageCompleted(message)
            if message.message_id == message_id
    )));
}

#[tokio::test]
async fn test_start_turn_handler_rejects_empty_input_before_session_creation() {
    let state =
        test_state_with_event_store(false, Arc::new(RecordingAgentExecutionStore::default())).await;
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
    let event_store = Arc::new(RecordingAgentExecutionStore::default());
    let state = test_state_with_event_store(false, event_store).await;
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
    let event_store = test_agent_execution_store().await;
    let worker_fixture = running_agent_events("mock-session", "turn-running").await;
    let state = state_for_execution(event_store, Some(worker_fixture)).await;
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
async fn submit_turn_input_handler_resumes_a_waiting_user_action() {
    let action = pending_dynamic_action("action-dynamic", "call-1", "Tool");
    let event_store = test_agent_execution_store().await;
    let worker_fixture = waiting_agent_events("mock-session", "turn-dynamic", action).await;
    let state = state_for_execution(event_store, Some(worker_fixture)).await;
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

    assert_eq!(response.status(), StatusCode::OK);
    let payload: Value = response_json(response).await;
    assert_eq!(payload["status"], "success");
    assert_eq!(payload["data"]["requestId"], "request-action");
    assert_eq!(payload["data"]["identity"]["turnId"], "turn-dynamic");
    assert_eq!(payload["data"]["messageId"], "msg_action_action-dynamic");
}
