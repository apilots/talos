use super::*;

#[tokio::test]
async fn retry_accepts_the_exact_initial_message_of_a_failed_canonical_turn() {
    let agent_execution = Arc::new(RecordingAgentExecution::default());
    let (service, _event_service, store, _message_queue) =
        test_service(agent_execution.clone()).await;
    create_test_session_record(&service, store.clone()).await;
    commit_terminal_source(
        &service,
        &agent_execution,
        store.as_ref(),
        "message-failed",
        CanonicalAgentEventPayload::TurnFailed(AgentTurnFailed {
            error: talos_error::ApiError {
                code: talos_error::ErrorCode::InternalError,
                message: "failed".to_string(),
                localization: None,
            },
            retryable: true,
        }),
    )
    .await;

    let actor = crate::Actor::regular(test_session().user_id);
    let request = TurnRetryParams {
        retry_wake_token: None,
        input: test_user_input("retry"),
        client_message_id: "client_message_retry".into(),
        retry_of_message_id: "message-failed".into(),
    };
    let response = service
        .submit_retry(&actor, test_session(), request.clone())
        .await
        .expect("failed canonical Turn should be retryable");
    assert_eq!(response.status, talos_types::TurnCommandStatus::Accepted);
    let replay = service
        .submit_retry(&actor, test_session(), request)
        .await
        .unwrap();
    assert_eq!(replay.turn_id, response.turn_id);
    assert_eq!(replay.request_id, response.request_id);
    assert_eq!(replay.message_id, response.message_id);
    wait_for_stream_requests(&agent_execution, 1).await;
    assert_eq!(agent_execution.stream_requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn retry_rejects_a_completed_canonical_turn() {
    let agent_execution = Arc::new(RecordingAgentExecution::default());
    let (service, _event_service, store, _message_queue) =
        test_service(agent_execution.clone()).await;
    create_test_session_record(&service, store.clone()).await;
    commit_terminal_source(
        &service,
        &agent_execution,
        store.as_ref(),
        "message-completed",
        CanonicalAgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason: AgentStopReason::EndTurn,
        }),
    )
    .await;

    for (source, code) in [
        (
            "missing-message",
            talos_error::ErrorCode::RetrySourceMismatch,
        ),
        (
            "message-completed",
            talos_error::ErrorCode::RetrySourceCompleted,
        ),
    ] {
        let error = service
            .submit_retry(
                &crate::Actor::regular(test_session().user_id),
                test_session(),
                TurnRetryParams {
                    retry_wake_token: None,
                    input: test_user_input("retry"),
                    client_message_id: "message-retry".to_string(),
                    retry_of_message_id: source.to_string(),
                },
            )
            .await
            .expect_err("completed canonical Turn must not be retried");

        assert!(error.is_code(code));
    }
}

#[tokio::test]
async fn retry_uses_worker_terminal_while_product_still_shows_running() {
    let execution = Arc::new(RecordingAgentExecution::default());
    let (service, _, store, _) = test_service(execution.clone()).await;
    let locks = tempfile::tempdir().unwrap();
    service.set_session_owner(talos_run_control::SessionOwner::new(
        locks.path(),
        talos_error::SessionOwnerKind::Server,
    ));
    create_test_session_record(&service, store.clone()).await;
    let identity = talos_agent_api::AgentTurnRef::new("s1", "original");
    let message =
        completed_agent_user_input("original", "initial", test_user_input("work"), 1).unwrap();
    seed_worker_fixture(
        &service,
        &store,
        &execution,
        canonical_user_admission(identity, message, 1, true),
    )
    .await;
    let retry = || TurnRetryParams {
        retry_wake_token: None,
        input: test_user_input("retry"),
        client_message_id: "retry-command".into(),
        retry_of_message_id: "initial".into(),
    };
    let actor = crate::Actor::regular(test_session().user_id);
    // A detached product projection does not by itself authorize another execution.
    let err = service
        .submit_retry(&actor, test_session(), retry())
        .await
        .unwrap_err();
    assert!(err.is_code(talos_error::ErrorCode::ActiveTurnRunning));
    let cursor = service
        .execution
        .event_service
        .delivery_cursor("s1")
        .await
        .unwrap()
        .unwrap();
    fail_worker_fixture(&execution, talos_error::ErrorCode::InternalError).await;
    assert!(worker_journal(&execution)
        .active_turn_state("s1")
        .await
        .unwrap()
        .is_none());
    assert_eq!(
        service
            .execution
            .event_service
            .delivery_cursor("s1")
            .await
            .unwrap(),
        Some(cursor)
    );
    let response = service
        .submit_retry(&actor, test_session(), retry())
        .await
        .unwrap();
    assert_eq!(response.status, talos_types::TurnCommandStatus::Accepted);
    assert_eq!(execution.stream_requests.lock().unwrap().len(), 1);
}

async fn commit_terminal_source(
    service: &TurnService,
    execution: &RecordingAgentExecution,
    store: &DatabaseSessionStore,
    message_id: &str,
    payload: CanonicalAgentEventPayload,
) {
    let identity = talos_agent_api::AgentTurnRef::new("s1", "turn-original");
    let message = completed_agent_user_input(
        &identity.turn_id,
        message_id,
        test_user_input("original"),
        1,
    )
    .expect("canonical User message should be valid");
    let mut events = canonical_user_admission(identity.clone(), message, 1, true);
    let sequence = events.last().unwrap().sequence + 1;
    events.push(CanonicalAgentEvent {
        identity,
        sequence,
        occurred_at: 2,
        payload,
    });
    seed_worker_fixture(service, store, execution, events).await;
}
