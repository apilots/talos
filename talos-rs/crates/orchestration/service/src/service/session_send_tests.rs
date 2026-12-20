use super::*;
use talos_error::ErrorCode;
use talos_types::{SessionSendInput, SessionSendRequest, SessionTreeIdentity};

#[tokio::test]
async fn send_checks_both_session_owners_and_worker_before_dispatch() {
    let (service, store) = test_application_mode(TestAgentExecutionMode::Accepted).await;
    let alice = Actor::regular("alice");
    let bob = Actor::regular("bob");
    let target = service
        .access
        .create_session(
            &alice,
            create_session_params("target", request_source(), None),
        )
        .await
        .unwrap();
    service.create_http_session(&bob, "foreign").await.unwrap();
    let mut remote = target.clone();
    remote.id = "remote".into();
    remote.execution_node_id = "another-worker".into();
    store.insert_session_record(&remote).await.unwrap();
    let mut child = target.clone();
    child.id = "child".into();
    child.tree_identity = SessionTreeIdentity::Subagent {
        tree_root_session_id: target.id.clone(),
        parent: AgentTurnRef::new(&target.id, "turn-1"),
        path: "/root/worker".parse().unwrap(),
    };
    store.insert_session_record(&child).await.unwrap();

    for (destination, source, expected) in [
        ("foreign", None, ErrorCode::ResourceNotFound),
        ("target", Some("foreign"), ErrorCode::ResourceNotFound),
        ("target", Some("remote"), ErrorCode::PermissionDenied),
        ("target", Some("child"), ErrorCode::InvalidRequest),
        ("child", None, ErrorCode::InvalidRequest),
    ] {
        let input = match source {
            Some(source) => SessionSendInput::Forward {
                turn: AgentTurnRef::new(source, "turn"),
                message_id: "message".into(),
            },
            None => SessionSendInput::Text {
                text: "hello".into(),
            },
        };
        let error = service
            .send_session_message(
                &alice,
                SessionSendRequest {
                    client_request_id: "request".into(),
                    session_id: destination.into(),
                    input,
                },
            )
            .await
            .unwrap_err();
        assert!(error.is_code(expected), "{destination} {source:?}: {error}");
    }
}

#[tokio::test]
async fn history_reads_session_input_provenance_from_the_worker() {
    let (service, store) = test_application_mode(TestAgentExecutionMode::Accepted).await;
    let actor = Actor::regular("member-user");
    let id = "direct-send";
    service.create_http_session(&actor, id).await.unwrap();
    let sent = service
        .send_session_message(
            &actor,
            SessionSendRequest {
                client_request_id: "send-once".into(),
                session_id: id.into(),
                input: SessionSendInput::Text {
                    text: "hello".into(),
                },
            },
        )
        .await
        .unwrap();
    let active = service
        .get_active_turn(&actor, id)
        .await
        .unwrap()
        .active_turn
        .unwrap();
    assert_eq!(active.active_turn.identity, sent.turn);
    assert!(active
        .messages
        .iter()
        .any(|message| message.message_id == sent.message_id));
    service
        .cancel_active_turn(&actor, id, &sent.turn.turn_id)
        .await
        .unwrap();
    let turn = service
        .get_session_history(
            &actor,
            talos_types::SessionHistoryRequest {
                session_id: id.into(),
                cursor: None,
                sort: None,
                limit: Some(1),
            },
        )
        .await
        .unwrap()
        .data
        .into_iter()
        .next()
        .unwrap();
    assert_eq!(turn.identity, sent.turn);
    assert_eq!(turn.session_inputs.unwrap()[0].message_id, sent.message_id);
    assert!(store
        .read_session_inputs(&[sent.turn])
        .await
        .unwrap()
        .is_empty());
}
