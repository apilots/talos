use super::*;
use crate::test_support::service_fixture::*;
use talos_types::{SessionSendInput, SessionSendRequest};

#[tokio::test]
async fn side_chat_is_private_replayable_and_survives_parent_settlement() {
    let (service, _) = test_application(
        TestAgentExecution::fixture(TestAgentExecutionMode::Accepted),
        configured_test_config_with_turn_model(),
    )
    .await;
    let actor = Actor::regular("alice");
    let id = "main";
    service.create_http_session(&actor, id).await.unwrap();
    let send = |request| service.session_side_chat(&actor, request);
    let request = |action| SessionSideChatRequest {
        session_id: id.into(),
        action,
    };
    let ask = |side_id, key: &str, text: &str| {
        request(SideChatAction::Ask {
            side_id,
            model_selection: None,
            client_request_id: key.into(),
            user_permission_mode: None,
            input: crate::test_support::test_user_input(text),
        })
    };
    let list = || send(request(SideChatAction::List { cursor: None }));
    let first = ask(None, "q1", "What is happening?");
    assert!(send(first.clone()).await.is_err());
    let parent = service
        .send_session_message(
            &actor,
            SessionSendRequest {
                session_id: id.into(),
                client_request_id: "start".into(),
                input: SessionSendInput::Text {
                    text: "main task".into(),
                },
            },
        )
        .await
        .unwrap()
        .turn;
    assert!(service
        .session_side_chat(&Actor::regular("bob"), first.clone())
        .await
        .is_err());
    let store = service.turns.core.execution_store().unwrap();
    let scope = store.session_scope(id).await.unwrap().unwrap();
    let generation = service
        .get_active_turn(&actor, id)
        .await
        .unwrap()
        .history_generation
        .unwrap();
    let (source, progress) = service
        .turns
        .side_progress(&scope, generation)
        .await
        .unwrap();
    assert_eq!(source, parent);
    assert!(progress.contains("main task") && progress.contains("Running"));
    let reply = send(first.clone()).await.unwrap();
    let Reply::Accepted { turn } = reply.clone() else {
        panic!()
    };
    assert_ne!(turn.session_id, id);
    assert_eq!(send(first).await.unwrap(), reply);
    assert!(send(ask(None, "q1", "changed"))
        .await
        .unwrap_err()
        .is_code(ErrorCode::IdempotencyConflict));
    assert!(send(ask(
        Some(turn.session_id.clone()),
        "q1",
        "What is happening?"
    ))
    .await
    .unwrap_err()
    .is_code(ErrorCode::IdempotencyConflict));
    assert!(send(ask(
        Some(turn.session_id.clone()),
        "busy",
        "Another question"
    ))
    .await
    .unwrap_err()
    .is_code(ErrorCode::ActiveTurnRunning));
    assert!(service
        .send_session_message(
            &actor,
            SessionSendRequest {
                session_id: turn.session_id.clone(),
                client_request_id: "bypass".into(),
                input: SessionSendInput::Text {
                    text: "steer".into()
                },
            },
        )
        .await
        .is_err());
    let SessionTreeIdentity::Side { path, .. } =
        store.tree_identity(&turn.session_id).await.unwrap()
    else {
        panic!("expected a persisted Side");
    };
    assert!(store
        .child_sessions(&scope, id, Some(&path), Some(1))
        .await
        .unwrap()
        .is_empty());
    let root = service
        .get_active_turn(&actor, id)
        .await
        .unwrap()
        .active_turn
        .unwrap();
    assert_eq!(root.active_turn.identity, parent);
    assert!(!root
        .messages
        .iter()
        .any(|message| message.is_subagent_report()));
    let child = service
        .get_active_turn(&actor, &turn.session_id)
        .await
        .unwrap()
        .active_turn
        .unwrap();
    assert!(!serde_json::to_string(&child.messages)
        .unwrap()
        .contains("main task"));
    assert_eq!(child.active_turn.identity, turn);
    let queue_input = |text: &str| talos_types::MessageQueueAddRequest {
        session_id: turn.session_id.clone(),
        input: crate::test_support::test_user_input(text),
    };
    assert!(send(ask(
        Some(turn.session_id.clone()),
        "goal",
        "/goal repair tests"
    ))
    .await
    .unwrap_err()
    .is_code(ErrorCode::InvalidRequest));
    assert!(service
        .add_queued_message(&actor, queue_input("/loop 5m check CI"))
        .await
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
    let queued = queue_input("Check this next");
    assert!(service
        .add_queued_message(&Actor::regular("bob"), queued.clone())
        .await
        .is_err());
    let (queue, message_id) = service
        .add_queued_message_with_receipt(&actor, queued)
        .await
        .unwrap();
    assert_eq!(queue.messages.len(), 1);
    let steered = service
        .submit_turn_input(
            &actor,
            talos_agent_api::SubmitTurnInputRequest {
                identity: turn.clone(),
                input: talos_agent_api::SubmitTurnInput::QueuedMessage { message_id },
                client_request_id: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(steered.identity, turn);
    assert!(service
        .get_session_subagents(
            &actor,
            SessionSubagentsRequest {
                session_id: id.into(),
                limit: None,
                cursor: None
            }
        )
        .await
        .unwrap()
        .data
        .is_empty());
    let Reply::List { data, .. } = list().await.unwrap() else {
        panic!()
    };
    assert_eq!(data.len(), 1);
    assert_eq!(data[0].title, "What is happening?");
    let parent_mode = service
        .get_session(&actor, id)
        .await
        .unwrap()
        .effective_mode;
    assert!(send(request(SideChatAction::Stop {
        turn: parent.clone()
    }))
    .await
    .is_err());
    let start_main = |side: &str| {
        request(SideChatAction::StartMain {
            side_id: side.into(),
            client_request_id: "start-main".into(),
            text: "Start plan B".into(),
        })
    };
    assert!(send(start_main(id)).await.is_err());
    let idle = start_main(&turn.session_id);
    assert!(send(idle.clone())
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    send(request(SideChatAction::Stop { turn: turn.clone() }))
        .await
        .unwrap();
    service
        .cancel_active_turn(&actor, id, &parent.turn_id)
        .await
        .unwrap();
    let (source, progress) = service
        .turns
        .side_progress(&scope, generation)
        .await
        .unwrap();
    assert_eq!(source, parent);
    assert!(progress.contains("idle") && progress.matches("main task").count() == 1);
    let selection = talos_types::ModelSelection::new(
        talos_types::ModelRef {
            provider: "anthropic".into(),
            id: "turn-model".into(),
        },
        Some(talos_types::ReasoningEffort::Medium),
    );
    let with_model = |model_selection| {
        request(SideChatAction::Ask {
            side_id: Some(turn.session_id.clone()),
            client_request_id: "q2".into(),
            user_permission_mode: Some(talos_types::UserPermissionMode::FullAccess),
            input: talos_types::AgentUserInput {
                content: vec![AgentUserContent::File {
                    file_id: "attachment".into(),
                }],
            },
            model_selection: Some(model_selection),
        })
    };
    let mut invalid = selection.clone();
    invalid.model_ref.id = "unknown".into();
    assert!(send(with_model(invalid)).await.is_err());
    let follow = with_model(selection.clone());
    let Reply::Accepted { turn: next } = send(follow.clone()).await.unwrap() else {
        panic!()
    };
    assert_eq!(next.session_id, turn.session_id);
    assert_ne!(next.turn_id, turn.turn_id);
    assert!(
        send(ask(Some(turn.session_id.clone()), "q2", "What changed?"))
            .await
            .unwrap_err()
            .is_code(ErrorCode::IdempotencyConflict)
    );
    assert!(service
        .get_active_turn(&actor, id)
        .await
        .unwrap()
        .active_turn
        .is_none());
    assert!(service
        .clear_session(&actor, id)
        .await
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    send(request(SideChatAction::Stop { turn: next }))
        .await
        .unwrap();
    let (_, message_id) = service
        .add_queued_message_with_receipt(&actor, queue_input("Continue"))
        .await
        .unwrap();
    let started = service
        .start_queued_message(
            &actor,
            talos_types::MessageQueueStartRequest {
                session_id: turn.session_id.clone(),
                message_id: Some(message_id),
            },
        )
        .await
        .unwrap();
    let resumed = AgentTurnRef::new(started.session_id, started.turn_id);
    let Reply::List { data: current, .. } = list().await.unwrap() else {
        panic!()
    };
    assert_eq!(current[0].model_selection, selection);
    assert_eq!(
        service
            .get_session(&actor, id)
            .await
            .unwrap()
            .effective_mode,
        parent_mode
    );
    assert_eq!(
        current[0].effective_mode,
        talos_types::UserPermissionMode::FullAccess
    );
    assert_eq!(
        service
            .get_session(&actor, id)
            .await
            .unwrap()
            .model_selection,
        data[0].model_selection
    );
    send(request(SideChatAction::Stop { turn: resumed }))
        .await
        .unwrap();
    let shared = send(idle.clone()).await.unwrap();
    assert_eq!(send(idle.clone()).await.unwrap(), shared);
    let Reply::Shared { turn: started } = shared else {
        panic!()
    };
    assert_eq!(started.session_id, id);
    assert_ne!(started.turn_id, parent.turn_id);
    service
        .cancel_active_turn(&actor, id, &started.turn_id)
        .await
        .unwrap();
    service.clear_session(&actor, id).await.unwrap();
    assert!(send(idle).await.is_err());
    assert!(service
        .get_active_turn(&actor, &turn.session_id)
        .await
        .is_err());
    assert!(send(follow).await.is_err());
    let Reply::List { data, .. } = list().await.unwrap() else {
        panic!("expected an empty Side list")
    };
    assert!(data.is_empty());
    assert!(service.delete_session(&actor, id).await.unwrap());
    assert!(service
        .sessions
        .load_binding(&turn.session_id)
        .await
        .unwrap()
        .is_none());
}
