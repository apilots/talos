//! Real Harness admission through both Worker entry points.
use super::*;
use talos_types::{SessionSendInput, SessionSendRequest};

#[tokio::test]
async fn session_send_appends_then_starts_once_across_replays() {
    for remote in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let store = open_journal(home.path()).await;
        let provider = FakeProvider::new(FakeMode::Input);
        let harness = create_agent_harness(
            TEST_AGENT_ID.into(),
            provider.clone(),
            store.clone(),
            Default::default(),
        );
        let execution = crate::ingress::WorkerExecution::new(
            if remote {
                auth().node_id
            } else {
                embedded_auth().node_id
            },
            config(home.path()),
            vec![(TEST_AGENT_ID.into(), harness)],
        )
        .with_execution_store(store.clone());
        let mut server = None;
        let client: Arc<dyn AgentHarness> = if remote {
            let adapter = AgentHarnessRpcAdapter::new(execution);
            register(&adapter, 90);
            let tls = TlsServer::start(home, |builder| {
                builder.add_service(AgentHarnessRpcServer::new(adapter))
            })
            .await;
            let client = tls.client(auth()).await;
            server = Some(tls);
            Arc::new(client)
        } else {
            execution.install_local_auth(&embedded_auth()).unwrap();
            execution
                .local_harness(
                    TEST_AGENT_ID.into(),
                    embedded_auth(),
                    uuid::Uuid::new_v4().to_string(),
                    Arc::new(|_, _| Box::pin(async { Ok(Box::new(()) as Box<dyn Send>) })),
                )
                .unwrap()
        };
        let turn = AgentTurnRef::new("session-1", "turn-1");
        let (events, settlement) = start_live(
            client.as_ref(),
            &provider,
            run_params(turn.clone(), "initial"),
        )
        .await;
        let send = |key: &str, text: &str, owner: &str| {
            client.session_send(
                context(AgentTurnRef::new("session-1", "")),
                owner.into(),
                SessionSendRequest {
                    session_id: "session-1".into(),
                    client_request_id: key.into(),
                    input: SessionSendInput::Text { text: text.into() },
                },
            )
        };
        assert!(send("one", "first", "wrong")
            .await
            .unwrap_err()
            .is_code(ErrorCode::PermissionDenied));
        let (a, b) = tokio::join!(
            send("one", "first", "user-1"),
            send("one", "first", "user-1")
        );
        let first = a.unwrap();
        assert_eq!(first, b.unwrap());
        assert_eq!(first.turn, turn);
        drain_finished(events, settlement).await.unwrap();
        assert_eq!(first, send("one", "first", "user-1").await.unwrap());
        assert!(send("one", "changed", "user-1")
            .await
            .unwrap_err()
            .is_code(ErrorCode::IdempotencyConflict));
        let second = send("two", "second", "user-1").await.unwrap();
        assert_ne!(first.turn, second.turn);
        assert_eq!(second, send("two", "second", "user-1").await.unwrap());
        let appended = send("three", "finish", "user-1").await.unwrap();
        assert_eq!(appended.turn, second.turn);
        wait_until(|| async { store.settlement(&second.turn).await.unwrap().is_some() }).await;
        assert_eq!(
            store.session_origins(&second.turn, 0).await.unwrap().len(),
            2
        );
        // No Worker row exists for this client-created primary Session yet.
        let fresh = client
            .session_send(
                context(AgentTurnRef::new("session-2", "")),
                "user-1".into(),
                SessionSendRequest {
                    session_id: "session-2".into(),
                    client_request_id: "fresh".into(),
                    input: SessionSendInput::Text {
                        text: "unrelated".into(),
                    },
                },
            )
            .await
            .unwrap();
        let forward = |target: &str, key: &str, source: &talos_types::SessionSendResponse| {
            client.session_send(
                context(AgentTurnRef::new(target, "")),
                "user-1".into(),
                SessionSendRequest {
                    session_id: target.into(),
                    client_request_id: key.into(),
                    input: SessionSendInput::Forward {
                        turn: source.turn.clone(),
                        message_id: source.message_id.clone(),
                    },
                },
            )
        };
        let forwarded = forward("session-2", "forward", &first).await.unwrap();
        let destination = fresh.turn.clone();
        wait_until(|| async { store.settlement(&destination).await.unwrap().is_some() }).await;
        assert_eq!(forwarded.turn, destination);
        let origins = store.session_origins(&destination, 0).await.unwrap();
        assert_eq!(origins.len(), 2);
        assert_eq!(origins[1].source, Some((first.turn.clone(), 0)));
        assert_eq!(origins[1].history.original_message_id, first.message_id);
        assert_eq!(origins[1].history.message_id, forwarded.message_id);
        assert!(forward("session-1", "return", &forwarded)
            .await
            .unwrap_err()
            .is_code(ErrorCode::PermissionDenied));
        // Only the forwarded message carries session-1 in its ancestry.
        let independent = forward("session-1", "independent", &fresh).await.unwrap();
        assert_eq!(independent.turn.session_id, "session-1");
        send("end", "finish", "user-1").await.unwrap();
        wait_until(|| async { store.settlement(&independent.turn).await.unwrap().is_some() }).await;
        client
            .clear_session(
                session_params(),
                execution_state(client.as_ref()).await.history_cursor,
            )
            .await
            .unwrap();
        assert!(send("one", "first", "user-1")
            .await
            .unwrap_err()
            .is_code(ErrorCode::IdempotencyConflict));
        if let Some(server) = server {
            server.close().await;
        }
    }
}

#[tokio::test]
async fn tool_send_binds_approval_to_the_input_and_cleared_generation() {
    use crate::rpc_host::tests::UnusedFiles;
    use talos_types::{
        AgentCaller, SandboxApprovalDecision, SessionToolSendApproval, SessionToolSendPolicy,
        SessionToolSendRequest, SessionToolSendResult,
    };

    let home = tempfile::tempdir().unwrap();
    let resources = crate::TalosWorkerResources {
        attachment_reader: Arc::new(UnusedFiles),
        tool_image_store: Arc::new(UnusedFiles),
        session_owner: None,
    };
    let workspace = tempfile::tempdir().unwrap();
    let settings = config_with_workspace(home.path(), workspace.path())
        .read()
        .unwrap()
        .clone();
    let worker = crate::TalosWorker::build(settings, resources.clone())
        .await
        .unwrap();
    worker.use_local_resources(move |_| Box::pin(std::future::ready(Ok(resources.clone()))));
    let provider = FakeProvider::new(FakeMode::Input);
    let harness = create_agent_harness(
        TEST_AGENT_ID.into(),
        provider.clone(),
        worker.execution_store(),
        Default::default(),
    );
    worker
        .router
        .replace(vec![(TEST_AGENT_ID.into(), Some(harness))]);
    let (host, auth) = worker
        .start_local(talos_error::SessionOwnerKind::Server)
        .await
        .unwrap();
    let client = host
        .execution
        .local_harness(
            TEST_AGENT_ID.into(),
            auth,
            uuid::Uuid::new_v4().to_string(),
            host.local_resources(),
        )
        .unwrap();
    let caller = AgentCaller {
        agent_id: TEST_AGENT_ID.into(),
        session_id: "caller".into(),
        turn_id: "live".into(),
    };
    let _streams = start_live(
        client.as_ref(),
        &provider,
        run_params(caller.turn_ref(), "parent"),
    )
    .await;
    let target = AgentTurnRef::new("session-1", "old");
    let run = client
        .start(run_params(target.clone(), "initial"))
        .await
        .unwrap();
    run.admission.permit.consume().await.unwrap();
    deliver_input(client.as_ref(), &provider, input_params(&target, "finish")).await;
    drain_finished(run.events, run.settlement).await.unwrap();
    let control = worker
        .tool_registry()
        .build_context("caller", "user-1", None)
        .session_control()
        .unwrap();
    let request = SessionToolSendRequest {
        caller: caller.clone(),
        user_id: "user-1".into(),
        call_id: "send".into(),
        session_id: target.session_id.clone(),
        input: SessionSendInput::Text {
            text: "approved".into(),
        },
        policy: SessionToolSendPolicy::RequireConfirmation,
        approval: None,
    };
    let approve = || async {
        let SessionToolSendResult::RequiresConfirmation {
            request_fingerprint,
        } = control.send(request.clone()).await.unwrap()
        else {
            panic!("expected confirmation")
        };
        SessionToolSendRequest {
            approval: Some(SessionToolSendApproval {
                request_fingerprint,
                decision: SandboxApprovalDecision::AllowOnce,
            }),
            ..request.clone()
        }
    };
    let denied = |req| async {
        assert!(control
            .send(req)
            .await
            .unwrap_err()
            .is_code(ErrorCode::PermissionDenied))
    };
    denied(SessionToolSendRequest {
        session_id: caller.session_id.clone(),
        ..request.clone()
    })
    .await;
    let stale = approve().await;
    client
        .clear_session(
            session_params(),
            execution_state(client.as_ref()).await.history_cursor,
        )
        .await
        .unwrap();
    denied(stale).await;
    let approved = approve().await;
    denied(SessionToolSendRequest {
        input: SessionSendInput::Text {
            text: "changed".into(),
        },
        ..approved.clone()
    })
    .await;
    let SessionToolSendResult::Sent(sent) = control.send(approved).await.unwrap() else {
        panic!("expected admission")
    };
    assert_eq!(sent.turn.session_id, target.session_id);
    assert_ne!(sent.turn, target);
    assert_eq!(
        worker
            .execution_store()
            .session_origins(&sent.turn, 1)
            .await
            .unwrap()[0]
            .history
            .message_id,
        sent.message_id
    );
    client.interrupt(interrupt_params(sent.turn)).await.unwrap();
    client
        .interrupt(interrupt_params(caller.turn_ref()))
        .await
        .unwrap();
    denied(request.clone()).await;
    worker.shutdown().await.unwrap();
}

#[tokio::test]
async fn waiting_target_retries_only_the_live_request() {
    let home = tempfile::tempdir().unwrap();
    let store = open_journal(home.path()).await;
    let harness = create_agent_harness(
        TEST_AGENT_ID.into(),
        FakeProvider::new(FakeMode::Waiting),
        store.clone(),
        Default::default(),
    );
    let worker = crate::ingress::WorkerExecution::new(
        embedded_auth().node_id,
        config(home.path()),
        vec![(TEST_AGENT_ID.into(), harness)],
    )
    .with_execution_store(store.clone());
    worker.install_local_auth(&embedded_auth()).unwrap();
    let client = worker
        .local_harness(
            TEST_AGENT_ID.into(),
            embedded_auth(),
            uuid::Uuid::new_v4().to_string(),
            Arc::new(|_, _| Box::pin(async { Ok(Box::new(()) as Box<dyn Send>) })),
        )
        .unwrap();
    let waiting = AgentTurnRef::new("session-1", "waiting");
    replay::waiting(
        client
            .start(run_params(waiting.clone(), "question"))
            .await
            .unwrap(),
    )
    .await;
    let send = |key: &str| {
        client.session_send(
            context(AgentTurnRef::new("session-1", "")),
            "user-1".into(),
            SessionSendRequest {
                session_id: "session-1".into(),
                client_request_id: key.into(),
                input: SessionSendInput::Text { text: key.into() },
            },
        )
    };
    let start = Instant::now();
    assert!(send("expired")
        .await
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    assert!(start.elapsed() >= Duration::from_secs(15));

    let start = Instant::now();
    let (response, ()) = tokio::join!(send("live"), async {
        tokio::time::sleep(Duration::from_millis(250)).await;
        assert_eq!(
            client.interrupt(interrupt_params(waiting)).await.unwrap(),
            AgentInterruptOutcome::Cancelled
        );
    });
    let sent = response.unwrap();
    assert!(start.elapsed() >= Duration::from_secs(5));
    assert_eq!(sent, send("live").await.unwrap());
    let origins = store.session_origins(&sent.turn, 0).await.unwrap();
    assert_eq!(origins.len(), 1);
    assert_eq!(origins[0].history.message_id, sent.message_id);
    client.interrupt(interrupt_params(sent.turn)).await.unwrap();
}
