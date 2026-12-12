use super::*;
use futures_util::stream;

fn test_auth() -> NodeAuth {
    NodeAuth {
        node_id: "node-cap-test".to_string(),
        token: "lease-token".to_string(),
    }
}

#[tokio::test]
async fn capability_gating_allows_declared_modules_and_rejects_missing_ones() {
    let (_in_tx, in_rx) = mpsc::channel::<Result<pb::NodeToControlFrame, Status>>(4);
    let inbound = tokio_stream::wrappers::ReceiverStream::new(in_rx);
    let (conn, mut outbound) = AgentExecutionConnection::accept_with_capabilities(
        test_auth(),
        vec![worker_capability::HARNESS.to_string()],
        inbound,
    );
    conn.ready().expect("send ready");
    let ready_frame = outbound.recv().await.expect("ready frame");
    assert!(matches!(
        ready_frame.body,
        Some(pb::control_to_node_frame::Body::Connected(pb::ConnectNodeResponse {
            capabilities,
            ..
        })) if capabilities == vec![worker_capability::HARNESS.to_string()]
    ));

    let skills_req = pb::worker_rpc_call::Request::Talos(Box::new(pb::TalosRequest {
        header: None,
        payload: Some(pb::talos_request::Payload::Skill(pb::SkillCommand {
            command: Some(pb::skill_command::Command::List(pb::SkillsListParams {
                include_disabled: false,
            })),
        })),
    }));
    let err = conn
        .invoke(stream::iter([skills_req]), 1000, RequestMode::Unary)
        .await
        .err()
        .expect("skills call should be rejected");
    assert_eq!(err.code(), tonic::Code::Unavailable);

    let harness_req = pb::worker_rpc_call::Request::Shutdown(Box::new(pb::ShutdownRequest {
        auth: None,
        params: None,
    }));
    let _stream = conn
        .invoke(stream::iter([harness_req]), 1000, RequestMode::ControlUnary)
        .await
        .expect("harness call should be admitted");
    let call_frame = outbound.recv().await.expect("call frame");
    assert!(matches!(
        call_frame.body,
        Some(pb::control_to_node_frame::Body::Call(_))
    ));
    conn.close();
}

#[tokio::test]
async fn empty_capability_list_defaults_to_full_builtin_support() {
    let (_in_tx, in_rx) = mpsc::channel::<Result<pb::NodeToControlFrame, Status>>(4);
    let inbound = tokio_stream::wrappers::ReceiverStream::new(in_rx);
    let (conn, _outbound) = AgentExecutionConnection::accept(test_auth(), inbound);
    assert!(conn.supports_capability(worker_capability::HARNESS));
    assert!(conn.supports_capability(worker_capability::SKILLS));
    assert!(conn.supports_capability(worker_capability::DESKTOP));
    conn.close();
}

#[tokio::test]
async fn control_calls_use_headroom_beyond_max_normal_calls() {
    let (_in_tx, in_rx) = mpsc::channel::<Result<pb::NodeToControlFrame, Status>>(4);
    let inbound = tokio_stream::wrappers::ReceiverStream::new(in_rx);
    let (conn, mut outbound) = AgentExecutionConnection::accept(test_auth(), inbound);
    let mut active = Vec::with_capacity(MAX_CALLS);
    for _ in 0..MAX_CALLS {
        let stream = conn
            .invoke(
                stream::iter([pb::worker_rpc_call::Request::Start(Box::default())])
                    .chain(stream::pending()),
                0,
                RequestMode::Streaming,
            )
            .await
            .expect("normal call within capacity");
        let frame = outbound.recv().await.expect("call frame");
        assert!(matches!(
            frame.body,
            Some(pb::control_to_node_frame::Body::Call(_))
        ));
        active.push(stream);
    }

    let overflow = conn
        .invoke(
            stream::iter([pb::worker_rpc_call::Request::GetConfig(Box::default())]),
            1_000,
            RequestMode::Unary,
        )
        .await
        .err()
        .expect("normal call beyond MAX_CALLS must be rejected");
    assert_eq!(overflow.code(), tonic::Code::Unavailable);

    let _control = conn
        .invoke(
            stream::iter([pb::worker_rpc_call::Request::SubmitInput(Box::default())])
                .chain(stream::pending()),
            0,
            RequestMode::ControlStreaming,
        )
        .await
        .expect("SubmitInput should use CONTROL_CALLS headroom");
    let control_frame = outbound.recv().await.expect("control frame");
    assert!(matches!(
        control_frame.body,
        Some(pb::control_to_node_frame::Body::Call(pb::WorkerRpcCall {
            request: Some(pb::worker_rpc_call::Request::SubmitInput(_)),
            ..
        }))
    ));
    conn.close();
}

#[tokio::test]
async fn invoke_timeout_emits_cancel_and_returns_timeout() {
    let (_in_tx, in_rx) = mpsc::channel::<Result<pb::NodeToControlFrame, Status>>(4);
    let inbound = tokio_stream::wrappers::ReceiverStream::new(in_rx);
    let (conn, mut outbound) = AgentExecutionConnection::accept(test_auth(), inbound);
    let mut stream = conn
        .invoke(
            stream::iter([pb::worker_rpc_call::Request::Shutdown(Box::default())]),
            20,
            RequestMode::ControlUnary,
        )
        .await
        .expect("control unary admitted");
    let call_frame = outbound.recv().await.expect("call frame");
    let call_id = match call_frame.body {
        Some(pb::control_to_node_frame::Body::Call(call)) => call.call_id,
        other => panic!("expected Call frame, got {other:?}"),
    };

    let status = stream
        .message()
        .await
        .expect_err("timed-out call should return Status error");
    let err = error_pb::decode_status(status);
    assert_eq!(err.error_code(), ErrorCode::Timeout);

    let cancel_frame = outbound.recv().await.expect("cancel frame");
    assert!(matches!(
        cancel_frame.body,
        Some(pb::control_to_node_frame::Body::Cancel(pb::CancelWorkerRpcCall {
            call_id: cancelled_id,
            ..
        })) if cancelled_id == call_id
    ));
    conn.close();
}
