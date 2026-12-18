use super::*;
use crate::test_support::{last_projected_event, ProjectTestWorkerEvents, TestWorkerEvents};
use talos_agent_api::{AgentTurnRef, SubmitTurnInput, SubmitTurnInputRequest};

#[tokio::test]
async fn waiting_input_replays_the_committed_response_without_claiming_twice() {
    let agent_execution = Arc::new(RecordingAgentExecution::default());
    let (service, _event_service, store, _message_queue) =
        test_service(agent_execution.clone()).await;
    create_test_session_record(store.clone()).await;
    seed_worker_fixture(
        &service,
        store.as_ref(),
        agent_execution.as_ref(),
        pending_dynamic_action_events(Some("tool-original")),
    )
    .await;
    let request = SubmitTurnInputRequest {
        identity: AgentTurnRef::new("s1", "turn-original"),
        input: SubmitTurnInput::UserActionResponse {
            action_id: "action-1".to_string(),
            response: UserActionResponse::DynamicToolResult(DynamicToolResult {
                output: "ok".to_string(),
                success: true,
            }),
        },
        client_request_id: Some("action-request-1".to_string()),
    };

    assert_input_replay(&service, request).await;
    assert_eq!(agent_execution.stream_requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn dynamic_tool_response_resumes_without_product_continuation_state() {
    let agent_execution = Arc::new(RecordingAgentExecution::default());
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let (service, _event_service, store, _message_queue) = test_service_with_storage(
        agent_execution.clone(),
        Arc::new(RecordingAgentCoordinator),
        storage.clone(),
    )
    .await;
    create_test_session_record(store.clone()).await;
    seed_worker_fixture(
        &service,
        store.as_ref(),
        agent_execution.as_ref(),
        pending_dynamic_action_events(Some("tool-original")),
    )
    .await;
    // An execution-side waiting fact is sufficient; no product Provider state is required.
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'agent_continuation_bindings'")
            .fetch_one(storage.pool())
            .await
            .unwrap(),
        0
    );

    service
        .submit_user_action(
            test_session(),
            "turn-original",
            "action-1",
            UserActionResponse::DynamicToolResult(talos_types::DynamicToolResult {
                output: "ok".to_string(),
                success: true,
            }),
            None,
        )
        .await
        .expect("dynamic Tool response should resume the waiting Turn");
    wait_for_canonical_terminal(store.as_ref()).await;

    let request = agent_execution
        .stream_requests
        .lock()
        .unwrap()
        .last()
        .cloned()
        .expect("resume request should be captured");
    assert_eq!(
        (
            request.context.turn_id,
            request.input.message_id,
            request.intent,
        ),
        (
            "turn-original".to_string(),
            "msg_action_action-1".to_string(),
            agent_protocol::AgentRunIntent::RespondUserAction,
        )
    );
    let events = store
        .list_agent_turn_events(&AgentTurnRef::new("s1", "turn-original"), 64)
        .await
        .unwrap();
    assert!(events.iter().any(|event| matches!(
        &event.event.payload,
        CanonicalAgentEventPayload::MessageCompleted(message)
            if message.message_id == "msg_action_action-1"
    )));
    assert!(matches!(
        events.last().map(|event| &event.event.payload),
        Some(CanonicalAgentEventPayload::TurnCompleted(_))
    ));
}

#[tokio::test]
async fn sandbox_cancel_is_one_canonical_response_and_one_terminal_fact() {
    let agent_execution = Arc::new(RecordingAgentExecution::default());
    *agent_execution.turn_errors_remaining.lock().unwrap() = 1;
    let coordinator = Arc::new(RecordingAgentCoordinator);
    let (service, _event_service, store, _message_queue) =
        test_service_with_coordinator(agent_execution.clone(), coordinator.clone()).await;
    create_test_session_record(store.clone()).await;
    seed_worker_fixture(
        &service,
        store.as_ref(),
        agent_execution.as_ref(),
        pending_sandbox_approval_events(),
    )
    .await;
    let response = UserActionResponse::SandboxApproval(SandboxApprovalDecision::Cancel);

    let accepted = service
        .submit_user_action(
            test_session(),
            "turn-original",
            "action-1",
            response.clone(),
            None,
        )
        .await
        .expect("cancel response should be accepted once");
    assert_eq!(accepted, UserActionState::Resuming);
    wait_for_canonical_terminal(store.as_ref()).await;

    let replay = service
        .submit_user_action(test_session(), "turn-original", "action-1", response, None)
        .await
        .expect("same canonical response should be idempotent");
    assert_eq!(replay, UserActionState::Cancelled);

    let events = store
        .list_agent_turn_events(&AgentTurnRef::new("s1", "turn-original"), 64)
        .await
        .unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(
                &event.event.payload,
                CanonicalAgentEventPayload::MessageCompleted(message)
                    if message.message_id == "msg_action_action-1"
            ))
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(
                event.event.payload,
                CanonicalAgentEventPayload::TurnCompleted(_)
                    | CanonicalAgentEventPayload::TurnFailed(_)
            ))
            .count(),
        1
    );
}

#[tokio::test]
async fn form_cancel_marks_user_action_state_cancelled_on_failed_turn() {
    let agent_execution = Arc::new(RecordingAgentExecution::default());
    *agent_execution.turn_errors_remaining.lock().unwrap() = 1;
    let coordinator = Arc::new(RecordingAgentCoordinator);
    let (service, _event_service, store, _message_queue) =
        test_service_with_coordinator(agent_execution.clone(), coordinator).await;
    create_test_session_record(store.clone()).await;
    let pending_action = PendingUserAction {
        action_id: "action-1".to_string(),
        call_id: "call-1".to_string(),
        item_id: Some("tool-original".to_string()),
        state: UserActionState::Pending,
        params: UserActionParams::Form(talos_types::UserFormParams {
            title: "Deploy Config".into(),
            description: None,
            fields: vec![talos_types::UserFormField {
                name: "confirm".into(),
                label: "Confirm".into(),
                description: None,
                required: true,
                kind: talos_types::UserFormFieldKind::Boolean { default: None },
            }],
        }),
    };
    seed_worker_fixture(
        &service,
        store.as_ref(),
        agent_execution.as_ref(),
        canonical_pending_action_events(pending_action, "tool-original", "AskUserForm"),
    )
    .await;
    let response = UserActionResponse::Form(talos_types::UserFormResponse::Cancelled);

    let accepted = service
        .submit_user_action(
            test_session(),
            "turn-original",
            "action-1",
            response.clone(),
            None,
        )
        .await
        .expect("form cancel response should be accepted");
    assert_eq!(accepted, UserActionState::Resuming);
    wait_for_canonical_terminal(store.as_ref()).await;

    let replay = service
        .submit_user_action(test_session(), "turn-original", "action-1", response, None)
        .await
        .expect("replaying cancelled form response should return Cancelled");
    assert_eq!(replay, UserActionState::Cancelled);
}

#[tokio::test]
async fn stale_user_action_response_cannot_reopen_a_terminal_turn() {
    let agent_execution = Arc::new(RecordingAgentExecution::default());
    let (service, _event_service, store, _message_queue) =
        test_service(agent_execution.clone()).await;
    create_test_session_record(store.clone()).await;
    insert_pending_dynamic_action(store.as_ref(), Some("tool-original")).await;
    settle_pending_turn(store.as_ref()).await;

    let error = service
        .submit_user_action(
            test_session(),
            "turn-original",
            "action-1",
            UserActionResponse::DynamicToolResult(DynamicToolResult {
                output: "ok".to_string(),
                success: true,
            }),
            None,
        )
        .await
        .expect_err("terminal Turn must reject a new action response");

    assert!(error.is_code(talos_error::ErrorCode::Conflict));
    assert!(agent_execution.stream_requests.lock().unwrap().is_empty());
}

async fn settle_pending_turn(store: &DatabaseSessionStore) {
    let identity = AgentTurnRef::new("s1", "turn-original");
    let _active = store
        .get_agent_active_turn("s1")
        .await
        .unwrap()
        .expect("waiting canonical Turn should exist");
    let events = store.list_agent_turn_events(&identity, 64).await.unwrap();
    store
        .project_test_events(TestWorkerEvents::new(vec![
            crate::test_support::canonical_event(
                identity,
                events.last().unwrap().event.sequence.saturating_add(1),
                10,
                CanonicalAgentEventPayload::TurnFailed(AgentTurnFailed {
                    error: talos_error::ApiError {
                        code: talos_error::ErrorCode::Cancelled,
                        message: "settled before response".to_string(),
                        localization: None,
                    },
                    retryable: false,
                }),
            ),
        ]))
        .await
        .map(last_projected_event)
        .expect("terminal canonical fact should commit");
}
