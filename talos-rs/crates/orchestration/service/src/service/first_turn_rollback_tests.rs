use super::*;

#[tokio::test]
async fn first_turn_idempotency_conflict_does_not_leave_session_record() {
    let (service, store, journal) = test_application_with_execution(
        TestAgentExecution::fixture(TestAgentExecutionMode::ExecutionFailed),
        Arc::new(TestAgentCoordinator {}),
        configured_test_config(),
    )
    .await;
    let actor = Actor::regular("member-user");
    let session = "session-idempotency-conflict";
    let first = service
        .start_turn(
            &actor,
            request_source(),
            start_turn_request(session, "different request"),
            Some("conflict-key".to_string()),
        )
        .await
        .unwrap();
    let identity = AgentTurnRef::new(session, &first.turn_id);
    tokio::time::timeout(Duration::from_secs(5), async {
        while journal.settlement(&identity).await.unwrap().is_none() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    service
        .turns
        .reconcile_execution_events(session)
        .await
        .unwrap();
    service
        .turns
        .settle_product_before_destruction(session)
        .await
        .unwrap();
    assert!(store.delete_session_record(session).await.unwrap());

    let result = service
        .start_turn(
            &actor,
            request_source(),
            start_turn_request(session, "hello"),
            Some("conflict-key".to_string()),
        )
        .await;

    assert!(result
        .as_ref()
        .is_err_and(|error| error.is_code(talos_error::ErrorCode::IdempotencyConflict)));
    assert_session_creation_rolled_back(&service, &store, session).await;
}

#[tokio::test]
async fn concurrent_first_send_replays_the_original_admission() {
    let (service, _) = test_application_mode(TestAgentExecutionMode::ExecutionFailed).await;
    let actor = Actor::regular("member-user");
    let submit = || {
        service.start_turn(
            &actor,
            request_source(),
            start_turn_request("concurrent-first", "hello"),
            Some("same-request".into()),
        )
    };
    let (one, two) = tokio::join!(submit(), submit());
    let accepted = one.unwrap();
    assert_eq!(two.unwrap(), accepted);
    assert_eq!(submit().await.unwrap(), accepted);
}
