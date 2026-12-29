use super::*;
use crate::test_support::service_fixture::*;
use talos_types::{SessionSendInput, SessionSendRequest, SessionSubagentsRequest};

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
    let list = |sides| {
        service.get_session_subagents(
            &actor,
            SessionSubagentsRequest {
                session_id: id.into(),
                sides,
                cursor: None,
                limit: None,
            },
        )
    };
    let stop = |identity: AgentTurnRef| {
        service.interrupt_turn(&actor, talos_agent_api::InterruptTurnRequest { identity })
    };
    let first = ask(None, "q1", "What is happening?");
    assert!(send(first.clone()).await.is_err());
    let message = |target: &str| {
        service.send_session_message(
            &actor,
            SessionSendRequest {
                session_id: target.into(),
                client_request_id: "start".into(),
                input: SessionSendInput::Text {
                    text: "main task".into(),
                },
            },
        )
    };
    let parent = message(id).await.unwrap().turn;
    assert!(service
        .session_side_chat(&Actor::regular("bob"), first.clone())
        .await
        .is_err());
    let store = service.turns.core.execution_store().unwrap();
    let scope = store.session_scope(id).await.unwrap().unwrap();
    let generation = store.history_generation(&scope).await.unwrap().unwrap();
    let (source, progress) = service
        .turns
        .side_progress(&scope, generation)
        .await
        .unwrap();
    assert_eq!(source, parent);
    assert!(progress.contains("main task") && progress.contains("Running"));
    let turn = send(first.clone()).await.unwrap();
    assert_ne!(turn.session_id, id);
    assert_eq!(send(first).await.unwrap(), turn);
    assert!(send(ask(None, "q1", "changed"))
        .await
        .unwrap_err()
        .is_code(ErrorCode::IdempotencyConflict));
    let follow_up = |key, text| send(ask(Some(turn.session_id.clone()), key, text));
    assert!(follow_up("q1", "What is happening?")
        .await
        .unwrap_err()
        .is_code(ErrorCode::IdempotencyConflict));
    assert!(follow_up("busy", "Another question")
        .await
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    assert!(message(&turn.session_id).await.is_err());
    let SessionTreeIdentity::Subagent {
        path,
        side: Some(_),
        ..
    } = store.tree_identity(&turn.session_id).await.unwrap()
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
    assert!(follow_up("goal", "/goal repair tests")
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
    assert!(list(None).await.unwrap().data.is_empty());
    let data = list(Some(true)).await.unwrap().data;
    assert_eq!(data.len(), 1);
    assert_eq!(data[0].side.as_ref().unwrap().title, "What is happening?");
    let initial = service.get_session(&actor, id).await.unwrap();
    assert_eq!(data[0].model_selection, initial.model_selection);
    if let Some(mode) = initial.effective_mode {
        assert_eq!(data[0].side.as_ref().unwrap().effective_mode, mode);
    }
    assert!(service
        .cancel_active_turn(&Actor::regular("bob"), &turn.session_id, &turn.turn_id)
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
    stop(turn.clone()).await.unwrap();
    stop(parent.clone()).await.unwrap();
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
    let next = send(follow.clone()).await.unwrap();
    assert_eq!(next.session_id, turn.session_id);
    assert_ne!(next.turn_id, turn.turn_id);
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
    stop(next).await.unwrap();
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
    let current = list(Some(true)).await.unwrap().data;
    assert_eq!(current[0].model_selection, selection);
    assert_eq!(
        current[0].side.as_ref().unwrap().effective_mode,
        talos_types::UserPermissionMode::FullAccess
    );
    let unchanged = service.get_session(&actor, id).await.unwrap();
    assert_eq!(unchanged.effective_mode, initial.effective_mode);
    assert_eq!(unchanged.model_selection, initial.model_selection);
    stop(resumed).await.unwrap();
    let started = send(idle.clone()).await.unwrap();
    assert_eq!(send(idle.clone()).await.unwrap(), started);
    assert_eq!(started.session_id, id);
    assert_ne!(started.turn_id, parent.turn_id);
    stop(started).await.unwrap();
    service.clear_session(&actor, id).await.unwrap();
    assert!(send(idle).await.is_err());
    assert!(service
        .get_active_turn(&actor, &turn.session_id)
        .await
        .is_err());
    assert!(send(follow).await.is_err());
    assert!(list(Some(true)).await.unwrap().data.is_empty());
    assert!(service.delete_session(&actor, id).await.unwrap());
    assert!(service
        .sessions
        .load_binding(&turn.session_id)
        .await
        .unwrap()
        .is_none());
}
