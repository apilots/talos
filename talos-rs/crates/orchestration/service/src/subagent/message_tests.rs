use super::*;

#[tokio::test]
async fn send_message_dispatches_to_the_exact_running_child_turn() {
    let services = test_services().await;
    let parent = create_parent(&services).await;
    let (child, turn_id) = create_live_running_child(&services, parent.clone()).await;

    let result = services
        .subagents
        .send_message(SendSubagentMessageRequest {
            caller: parent,
            target: target(&child),
            message: "Focus on tests".to_string(),
        })
        .await
        .unwrap();
    let inputs = services.executor.recorded_inputs(1).await;

    assert!(result.accepted);
    assert_eq!(result.subagent, child);
    assert_eq!(result.agent_id, "reviewer");
    assert_eq!(result.turn.turn_id, turn_id);
    assert_eq!(inputs[0].agent_id, "reviewer");
    assert_eq!(inputs[0].identity.turn_id, turn_id);
    assert_eq!(message_text(&inputs[0].input), Some("Focus on tests"));
}

#[tokio::test]
async fn send_message_rejects_a_non_running_child() {
    let services = test_services().await;
    let parent = create_parent(&services).await;
    let spawned = services
        .subagents
        .spawn(SpawnSubagentRequest {
            model_selection: None,
            caller: parent.clone(),
            task_name: "research".to_string(),
            prompt: "Review".to_string(),
        })
        .await
        .unwrap();

    services
        .subagents
        .wait(wait_request(parent.clone(), &spawned.subagent, 1_000))
        .await
        .unwrap();

    let error = services
        .subagents
        .send_message(SendSubagentMessageRequest {
            caller: parent,
            target: target(&spawned.subagent),
            message: "Too late".to_string(),
        })
        .await
        .unwrap_err();

    assert!(error.is_code(talos_error::ErrorCode::Conflict));
    assert!(services.executor.inputs.lock().unwrap().is_empty());
}

#[tokio::test]
async fn send_message_admits_input_then_settles_a_provider_rejection() {
    let services = test_services().await;
    let parent = create_parent(&services).await;
    let (child, _turn_id) = create_live_running_child(&services, parent.clone()).await;
    *services.executor.input_error.lock().unwrap() = Some(TalosError::new(
        talos_error::ErrorCode::ResourceNotFound,
        "message input closed".to_string(),
    ));

    let result = services
        .subagents
        .send_message(SendSubagentMessageRequest {
            caller: parent,
            target: target(&child),
            message: "Too late".to_string(),
        })
        .await
        .unwrap();

    assert!(result.accepted);
    services.subagents.turns.drain_execution_delivery().await;
    let terminal = services
        .store
        .get_latest_agent_terminal_event(&child.session_id)
        .await
        .unwrap()
        .unwrap();
    let CanonicalAgentEventPayload::TurnFailed(failure) = terminal.payload else {
        panic!("Provider input rejection must fail the admitted Turn");
    };
    assert_eq!(failure.error.code, talos_error::ErrorCode::ResourceNotFound);
    assert_eq!(failure.error.message, "message input closed");
}
