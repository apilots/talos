use super::*;

#[tokio::test]
async fn interrupt_turn_without_matching_active_turn_returns_not_found() {
    let (service, _store) = test_application_with_coordinator(
        Arc::new(TestAgentExecution {
            mode: TestAgentExecutionMode::ExecutionFailed,
        }),
        Arc::new(TestAgentCoordinator {}),
        configured_test_config(),
    )
    .await;
    let actor = Actor::regular("member-user");
    service
        .create_session(
            &actor,
            create_session_params("session-interrupt-idempotent", request_source(), None),
        )
        .await
        .expect("session should be created");

    let error = service
        .interrupt_turn(
            &actor,
            talos_agent_api::InterruptTurnRequest {
                identity: talos_types::AgentTurnRef::new(
                    "session-interrupt-idempotent",
                    "turn-missing",
                ),
            },
        )
        .await
        .expect_err("interrupt without matching active turn should fail");

    assert!(error.is_code(talos_error::ErrorCode::ResourceNotFound));
}

#[tokio::test]
async fn interrupt_turn_unknown_session_returns_not_found() {
    let (service, _store) = test_application_with_coordinator(
        Arc::new(TestAgentExecution {
            mode: TestAgentExecutionMode::ExecutionFailed,
        }),
        Arc::new(TestAgentCoordinator {}),
        configured_test_config(),
    )
    .await;

    let error = service
        .interrupt_turn(
            &Actor::regular("member-user"),
            talos_agent_api::InterruptTurnRequest {
                identity: talos_types::AgentTurnRef::new("missing-session", "turn-missing"),
            },
        )
        .await
        .expect_err("unknown session should be rejected");

    assert!(error.is_code(talos_error::ErrorCode::ResourceNotFound));
}
