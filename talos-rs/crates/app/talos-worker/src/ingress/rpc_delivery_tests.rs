//! Authenticated delivery commands over the remote Worker connection.
use super::*;

#[tokio::test]
async fn tls_session_delivery_binds_receipts_and_batch_attribution_to_the_owner() {
    use agent_protocol::{DeliveryCommand, DeliveryScope};
    use talos_types::{SessionSendInput, SessionSendRequest};

    let home = tempfile::tempdir().unwrap();
    let journal = open_journal(home.path()).await;
    let provider = FakeProvider::new(FakeMode::Release);
    let harness = create_agent_harness(
        TEST_AGENT_ID.into(),
        provider.clone(),
        journal.clone(),
        Default::default(),
    );
    let execution = crate::ingress::WorkerExecution::new(
        auth().node_id,
        config(home.path()),
        vec![(TEST_AGENT_ID.into(), harness)],
    )
    .with_execution_store(journal);
    let adapter = AgentHarnessRpcAdapter::new(execution);
    register(&adapter, 90);
    let server = TlsServer::start(home, |builder| {
        builder.add_service(AgentHarnessRpcServer::new(adapter))
    })
    .await;
    let remote = server.client(auth()).await;
    let mut forged = run_params(AgentTurnRef::new("session-1", "forged"), "forged-delivery");
    forged.input.blocks = vec![talos_agent_api::AgentMessageBlock {
        block_id: "forged".into(),
        status: talos_agent_api::AgentMessageBlockStatus::Completed,
        content: talos_agent_api::AgentMessageBlockContent::UserContent(
            talos_types::AgentUserContent::Text {
                text: "forged".into(),
            },
        ),
        started_at: 1,
        completed_at: Some(1),
    }];
    forged.delivery_input = Some("forged-delivery".into());
    expect_start_error(
        &remote,
        forged,
        ErrorCode::PermissionDenied,
        "external starts cannot inject delivery inputs",
    )
    .await;
    let params = run_params(AgentTurnRef::new("session-1", "turn-1"), "message-1");
    let mut context = params.context.clone();
    context.turn_id.clear();
    let (events, settlement) = start_live(&remote, &provider, params).await;
    context.history_cursor = Some(execution_state(&remote).await.history_cursor);
    let request = SessionSendRequest {
        client_request_id: "once".into(),
        session_id: context.session.session_id.clone(),
        input: SessionSendInput::Text {
            text: "later".into(),
        },
    };
    let saved = DeliveryScope::Saved(Box::new(context.session.clone()));
    let prepared = DeliveryScope::Prepared(Box::new(context));
    let reserve = DeliveryCommand::Reserve(request.clone());
    let err = remote
        .session_delivery(prepared.clone(), "another".into(), reserve.clone())
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::PermissionDenied));
    let receipt = remote
        .session_delivery(prepared, "user-1".into(), reserve)
        .await
        .unwrap()
        .receipt
        .unwrap();
    let replay = remote
        .session_delivery(
            saved.clone(),
            "user-1".into(),
            DeliveryCommand::Replay(request),
        )
        .await
        .unwrap();
    assert_eq!(replay.receipt.as_ref(), Some(&receipt));
    let command = DeliveryCommand::Attribution {
        delivery_ids: vec![receipt.delivery_id.clone(), "missing".into()],
    };
    let err = remote
        .session_delivery(saved.clone(), "another".into(), command.clone())
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::PermissionDenied));
    let reply = remote
        .session_delivery(saved, "user-1".into(), command)
        .await
        .unwrap();
    assert_eq!(reply.attributions.len(), 1);
    assert_eq!(reply.attributions[0].delivery_id, receipt.delivery_id);
    provider.release.notify_one();
    drain_finished(events, settlement).await.unwrap();
    server.close().await;
}
