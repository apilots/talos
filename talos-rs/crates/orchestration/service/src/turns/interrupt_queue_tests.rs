use crate::test_support::service_fixture::*;

#[tokio::test]
async fn interrupt_requires_the_current_turn_and_pauses_until_explicit_queue_start() {
    let (service, _store, journal) = test_application_with_execution(
        TestAgentExecution::fixture(TestAgentExecutionMode::Accepted),
        configured_test_config(),
    )
    .await;
    let actor = Actor::regular("member-user");
    service
        .create_http_session(&actor, "session-interrupt-queue")
        .await
        .expect("session should be created");
    let started = service
        .start_turn(
            &actor,
            request_source(),
            start_turn_request("session-interrupt-queue", "running"),
            None,
        )
        .await
        .expect("Harness admits a live Turn");
    let identity = AgentTurnRef::new("session-interrupt-queue", started.turn_id);

    let stale_error = service
        .interrupt_turn(
            &actor,
            talos_agent_api::InterruptTurnRequest {
                identity: talos_types::AgentTurnRef::new("session-interrupt-queue", "turn-stale"),
            },
        )
        .await
        .expect_err("stale interrupt must not cancel the current turn");
    assert!(stale_error.is_code(talos_error::ErrorCode::ResourceNotFound));

    service
        .interrupt_turn(
            &actor,
            talos_agent_api::InterruptTurnRequest {
                identity: identity.clone(),
            },
        )
        .await
        .expect("current turn interrupt should be accepted");
    assert!(journal
        .active_turn_state("session-interrupt-queue")
        .await
        .expect("active turn should load after interrupt")
        .is_none());
    let session = service
        .access
        .load_session(&actor, "session-interrupt-queue")
        .await
        .expect("session should be readable");
    let reply = service
        .turns
        .queue_command(
            &session,
            agent_protocol::QueueCommand::Add(crate::test_support::test_user_input(
                "continue explicitly",
            )),
        )
        .await
        .unwrap();
    assert!(reply.started.is_none());
    let queue = reply.queue;
    service
        .start_queued_message(
            &actor,
            MessageQueueStartRequest {
                session_id: session.id,
                message_id: Some(queue.messages[0].id.clone()),
            },
        )
        .await
        .expect("explicit start should resume queue execution");

    assert!(service
        .message_queue
        .list("session-interrupt-queue")
        .unwrap()
        .messages
        .is_empty());
}

#[tokio::test]
async fn interrupting_a_waiting_action_commits_one_canonical_terminal_fact() {
    use talos_types::{
        DynamicToolResultParams, PendingUserAction, UserActionParams, UserActionState,
    };

    let (service, store, journal) = test_application_with_execution(
        TestAgentExecution::fixture(TestAgentExecutionMode::ExecutionFailed),
        configured_test_config(),
    )
    .await;
    let actor = Actor::regular("member-user");
    service
        .create_http_session(&actor, "session-waiting-cancel")
        .await
        .unwrap();
    let identity = talos_agent_api::AgentTurnRef::new("session-waiting-cancel", "turn-waiting");
    let mut events = running_turn_events(&identity.session_id, &identity.turn_id, "msg-waiting");
    events.push(talos_agent_api::AgentEvent {
        identity: identity.clone(),
        sequence: events.last().unwrap().sequence.saturating_add(1),
        occurred_at: 2,
        payload: talos_agent_api::AgentEventPayload::MessageStarted(
            talos_agent_api::AgentMessageStarted {
                message: talos_agent_api::AgentMessage {
                    message_id: "agent-waiting".to_string(),
                    turn_id: identity.turn_id.clone(),
                    role: talos_agent_api::AgentMessageRole::Agent,
                    status: talos_agent_api::AgentMessageStatus::InProgress,
                    blocks: Vec::new(),
                    created_at: 2,
                    completed_at: None,
                },
            },
        ),
    });
    events.push(talos_agent_api::AgentEvent {
        identity: identity.clone(),
        sequence: events.last().unwrap().sequence.saturating_add(1),
        occurred_at: 3,
        payload: talos_agent_api::AgentEventPayload::MessageBlockStarted(
            talos_agent_api::AgentMessageBlockStarted {
                message_id: "agent-waiting".to_string(),
                block: talos_agent_api::AgentMessageBlock {
                    block_id: "tool-1".to_string(),
                    status: talos_agent_api::AgentMessageBlockStatus::Running,
                    content: talos_agent_api::AgentMessageBlockContent::ToolCall(
                        talos_agent_api::AgentToolCall {
                            call_id: "call-1".to_string(),
                            name: "AskUser".to_string(),
                            arguments: talos_agent_api::AgentToolCallArguments::Streaming {
                                json_fragment: "{}".to_string(),
                            },
                            progress: Vec::new(),
                        },
                    ),
                    started_at: 3,
                    completed_at: None,
                },
            },
        ),
    });
    events.push(talos_agent_api::AgentEvent {
        identity: identity.clone(),
        sequence: events.last().unwrap().sequence.saturating_add(1),
        occurred_at: 2,
        payload: talos_agent_api::AgentEventPayload::WaitingForInput(
            talos_agent_api::AgentPendingInput::UserAction {
                action: PendingUserAction {
                    action_id: "action-1".to_string(),
                    call_id: "call-1".to_string(),
                    item_id: Some("tool-1".to_string()),
                    state: UserActionState::Pending,
                    params: UserActionParams::DynamicToolResult(DynamicToolResultParams {
                        tool_name: "AskUser".to_string(),
                    }),
                },
            },
        ),
    });
    seed_execution_fixture(
        &service,
        store.as_ref(),
        journal.as_ref(),
        events,
        Some(talos_agent_api::AgentContinuationRef {
            opaque_id: "continuation-waiting".into(),
        }),
    )
    .await;

    service
        .interrupt_turn(
            &actor,
            talos_agent_api::InterruptTurnRequest {
                identity: talos_types::AgentTurnRef::new("session-waiting-cancel", "turn-waiting"),
            },
        )
        .await
        .unwrap();

    // The persisted waiting settlement proves there is no live Provider to cancel.
    assert!(journal
        .active_turn_state("session-waiting-cancel")
        .await
        .unwrap()
        .is_none());
    assert!(
        service
            .events
            .event_service()
            .pending_settlements(&identity.session_id)
            .await
            .unwrap()
            .is_empty(),
        "interrupt must consume the durable settlement without a later reconciliation"
    );
    let events = journal.turn_events(&identity).await.unwrap();
    assert!(matches!(
        events.last().map(|event| &event.payload),
        Some(talos_agent_api::AgentEventPayload::TurnFailed(failed))
            if failed.error.code == talos_error::ErrorCode::Cancelled
    ));
}

fn running_turn_events(
    session_id: &str,
    turn_id: &str,
    message_id: &str,
) -> Vec<talos_agent_api::AgentEvent> {
    let identity = talos_agent_api::AgentTurnRef::new(session_id, turn_id);
    let message = crate::turns::completed_agent_user_input(
        turn_id,
        message_id,
        crate::test_support::test_user_input("running"),
        1,
    )
    .unwrap();
    crate::test_support::canonical_user_admission(identity, message, 1, true)
}

#[tokio::test]
async fn stale_branch_cannot_prevent_interruption_of_a_live_sibling() {
    let (service, _, journal) = test_application_with_execution(
        TestAgentExecution::fixture(TestAgentExecutionMode::Accepted),
        configured_test_config(),
    )
    .await;
    let actor = Actor::regular("member-user");
    let mut live = Vec::new();
    for session_id in ["reused", "sibling"] {
        service
            .create_http_session(&actor, session_id)
            .await
            .unwrap();
        let started = service
            .start_turn(
                &actor,
                request_source(),
                start_turn_request(session_id, "running"),
                None,
            )
            .await
            .unwrap();
        live.push(AgentTurnRef::new(session_id, started.turn_id));
    }
    let unrelated = std::mem::replace(&mut live[0], AgentTurnRef::new("reused", "finished"));
    service
        .interrupt_agent_work(&actor, "primary", live)
        .await
        .unwrap();
    assert_eq!(
        journal
            .active_turn_state("reused")
            .await
            .unwrap()
            .unwrap()
            .0,
        unrelated
    );
    assert!(journal
        .active_turn_state("sibling")
        .await
        .unwrap()
        .is_none());
    service
        .cancel_active_turn(&actor, "reused", &unrelated.turn_id)
        .await
        .unwrap();
}
