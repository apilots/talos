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
