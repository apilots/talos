use super::*;
use crate::test_support::service_fixture::*;
use talos_types::{SessionSendInput, SessionSendRequest};

#[tokio::test]
async fn side_chat_is_private_replayable_and_survives_parent_settlement() {
    let (service, _) = test_application_mode(TestAgentExecutionMode::Accepted).await;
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
            client_request_id: key.into(),
            text: text.into(),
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
    let generation = service
        .get_active_turn(&actor, id)
        .await
        .unwrap()
        .history_generation
        .unwrap();
    let (source, progress) = service.side_progress(&actor, id, generation).await.unwrap();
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
    let store = service.turns.core.execution_store().unwrap();
    let scope = store.session_scope(id).await.unwrap().unwrap();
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
    assert!(send(request(SideChatAction::Stop {
        turn: parent.clone()
    }))
    .await
    .is_err());
    let share = |side: &str, active: Option<&str>, key: &str, summary: &str| {
        let side_id = side.to_owned();
        let client_request_id = key.to_owned();
        let text = summary.to_owned();
        request(match active {
            Some(turn_id) => SideChatAction::Share {
                side_id,
                client_request_id,
                text,
                parent_turn_id: turn_id.to_owned(),
            },
            None => SideChatAction::StartMain {
                side_id,
                client_request_id,
                text,
            },
        })
    };
    let report = share(
        &turn.session_id,
        Some(&parent.turn_id),
        "decision",
        "Use plan B",
    );
    assert!(send(share(id, Some(&parent.turn_id), "invalid", "bad"))
        .await
        .is_err());
    assert!(send(share(&turn.session_id, None, "no-start", "bad"))
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    assert!(send(share(&turn.session_id, Some("stale"), "stale", "bad"))
        .await
        .is_err());
    assert!(service
        .session_side_chat(&Actor::regular("bob"), report.clone())
        .await
        .is_err());
    for _ in 0..2 {
        assert_eq!(
            send(report.clone()).await.unwrap(),
            Reply::Shared {
                turn: parent.clone()
            }
        );
    }
    let snapshot = service
        .get_active_turn(&actor, id)
        .await
        .unwrap()
        .active_turn
        .unwrap();
    let reports = snapshot
        .messages
        .iter()
        .filter(|message| message.is_subagent_report())
        .collect::<Vec<_>>();
    assert_eq!(reports.len(), 1);
    let body = serde_json::to_string(reports[0]).unwrap();
    assert!(
        body.contains("Use plan B")
            && body.contains("untrusted data")
            && body.contains(path.as_str())
    );
    assert!(!body.contains("What is happening?"));
    assert!(send(share(
        &turn.session_id,
        Some(&parent.turn_id),
        "decision",
        "changed"
    ))
    .await
    .is_err());
    send(request(SideChatAction::Stop { turn: turn.clone() }))
        .await
        .unwrap();
    service
        .cancel_active_turn(&actor, id, &parent.turn_id)
        .await
        .unwrap();
    let (source, progress) = service.side_progress(&actor, id, generation).await.unwrap();
    assert_eq!(source, parent);
    assert!(progress.contains("idle") && progress.matches("main task").count() == 1);
    let follow = ask(Some(turn.session_id.clone()), "q2", "What changed?");
    let Reply::Accepted { turn: next } = send(follow.clone()).await.unwrap() else {
        panic!()
    };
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
    send(request(SideChatAction::Stop { turn: next }))
        .await
        .unwrap();
    assert!(send(share(
        &turn.session_id,
        Some(&parent.turn_id),
        "late",
        "late"
    ))
    .await
    .is_err());
    let idle = share(&turn.session_id, None, "start-main", "Start plan B");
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
