use super::*;
use talos_error::ErrorCode;
use talos_types::{
    SessionHistoryRequest, SessionSendInput, SessionSendRequest, SessionTreeIdentity,
};

#[tokio::test]
async fn client_session_send_rejects_unauthenticated_foreign_subagent_and_remote_without_worker() {
    let (service, store) = test_application_mode(TestAgentExecutionMode::Accepted).await;

    let alice = Actor::regular("alice");
    let bob = Actor::regular("bob");
    let target = service
        .access
        .create_session(
            &alice,
            create_session_params("alice-target", request_source(), None),
        )
        .await
        .unwrap();
    let source = service
        .access
        .create_session(
            &alice,
            create_session_params("alice-source", request_source(), None),
        )
        .await
        .unwrap();
    let mut remote_session = target.clone();
    remote_session.id = "alice-remote".into();
    remote_session.execution_node_id = "worker-remote".into();
    store.insert_session_record(&remote_session).await.unwrap();

    let mut subagent_session = target.clone();
    subagent_session.id = "alice-child".into();
    subagent_session.tree_identity = SessionTreeIdentity::Subagent {
        tree_root_session_id: target.id.clone(),
        parent: AgentTurnRef::new(&target.id, "turn-1"),
        path: "/root/worker".parse().unwrap(),
    };
    store
        .insert_session_record(&subagent_session)
        .await
        .unwrap();

    // 1. Unauthenticated (empty user_id) rejected before reservation.
    let err = service
        .send_session_message(
            &Actor::regular("   "),
            SessionSendRequest {
                client_request_id: "req-unauth".into(),
                session_id: target.id.clone(),
                input: SessionSendInput::Text { text: "hi".into() },
            },
        )
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::Unauthenticated));

    // 3. Foreign actor cannot send to Alice's target or forward from Alice's source.
    let err = service
        .send_session_message(
            &bob,
            SessionSendRequest {
                client_request_id: "req-foreign".into(),
                session_id: target.id.clone(),
                input: SessionSendInput::Text { text: "hi".into() },
            },
        )
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::ResourceNotFound));

    let bob_target = service
        .access
        .create_session(
            &bob,
            create_session_params("bob-target", request_source(), None),
        )
        .await
        .unwrap();
    let error = service
        .send_session_message(
            &bob,
            SessionSendRequest {
                client_request_id: "foreign-source".into(),
                session_id: bob_target.id,
                input: SessionSendInput::Forward {
                    turn: AgentTurnRef::new(&source.id, "turn"),
                    message_id: "message".into(),
                },
            },
        )
        .await
        .unwrap_err();
    assert!(error.is_code(ErrorCode::ResourceNotFound));

    // 4. Child/subagent target or forward source rejected before reservation.
    let err = service
        .send_session_message(
            &alice,
            SessionSendRequest {
                client_request_id: "req-child".into(),
                session_id: subagent_session.id.clone(),
                input: SessionSendInput::Text { text: "hi".into() },
            },
        )
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::InvalidRequest));

    let err = service
        .send_session_message(
            &alice,
            SessionSendRequest {
                client_request_id: "req-child-src".into(),
                session_id: target.id.clone(),
                input: SessionSendInput::Forward {
                    turn: AgentTurnRef::new(&subagent_session.id, "t1"),
                    message_id: "m1".into(),
                },
            },
        )
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::InvalidRequest));

    // 5. Unsupported remote Worker target and remote forward source rejected before reservation.
    let err = service
        .send_session_message(
            &alice,
            SessionSendRequest {
                client_request_id: "req-remote-target".into(),
                session_id: remote_session.id.clone(),
                input: SessionSendInput::Text { text: "hi".into() },
            },
        )
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::InvalidRequest));

    let err = service
        .send_session_message(
            &alice,
            SessionSendRequest {
                client_request_id: "req-remote-src".into(),
                session_id: target.id.clone(),
                input: SessionSendInput::Forward {
                    turn: AgentTurnRef::new(&remote_session.id, "t1"),
                    message_id: "m1".into(),
                },
            },
        )
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::InvalidRequest));

    // Ordinary remote Session list and history remain unaffected.
    let remote_history = service
        .get_session_history(
            &alice,
            SessionHistoryRequest {
                include_delivery_input: false,
                sort: None,
                session_id: remote_session.id.clone(),
                cursor: None,
                limit: None,
            },
        )
        .await
        .unwrap();
    assert!(remote_history.data.is_empty());

    // Without embedded Worker port attached, embedded send fails safely with ServiceUnavailable.
    let (no_port_service, _) = test_application_mode(TestAgentExecutionMode::Accepted).await;
    let s = no_port_service
        .access
        .create_session(
            &alice,
            create_session_params("s-noport", request_source(), None),
        )
        .await
        .unwrap();
    let err = no_port_service
        .send_session_message(
            &alice,
            SessionSendRequest {
                client_request_id: "req-noport".into(),
                session_id: s.id,
                input: SessionSendInput::Text { text: "hi".into() },
            },
        )
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::ServiceUnavailable));
}
