use super::*;

#[tokio::test]
async fn first_turn_idempotency_conflict_does_not_leave_session_record() {
    let (service, store) = test_application(
        Arc::new(TestAgentExecution {
            mode: TestAgentExecutionMode::ExecutionFailed,
        }),
        configured_test_config(),
    )
    .await;
    let reservation = store
        .reserve_command(turn_submission_reservation(
            "session-idempotency-conflict",
            "conflict-key",
            "different-request-hash",
        ))
        .await
        .expect("idempotency reserve should succeed");
    assert!(matches!(reservation, IdempotencyReservation::Reserved(_)));

    let result = service
        .start_turn(
            &Actor::regular("member-user"),
            request_source(),
            start_turn_request("session-idempotency-conflict", "hello"),
            Some("conflict-key".to_string()),
        )
        .await;

    assert!(result
        .as_ref()
        .is_err_and(|error| error.is_code(talos_error::ErrorCode::IdempotencyConflict)));
    assert_session_creation_rolled_back(&service, &store, "session-idempotency-conflict", None)
        .await;
}
