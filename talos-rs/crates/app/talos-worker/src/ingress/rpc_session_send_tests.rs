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
        let destination = AgentTurnRef::new("session-2", "turn-2");
        let run = client
            .start(run_params(destination.clone(), "initial-2"))
            .await
            .unwrap();
        run.admission.permit.consume().await.unwrap();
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
        drain_finished(run.events, run.settlement).await.unwrap();
        assert_eq!(forwarded.turn, destination);
        let origins = store.session_origins(&destination, 0).await.unwrap();
        assert_eq!(origins.len(), 1);
        assert_eq!(origins[0].source, Some((first.turn.clone(), 0)));
        assert_eq!(origins[0].history.original_message_id, first.message_id);
        assert_eq!(origins[0].history.message_id, forwarded.message_id);
        assert!(forward("session-1", "return", &forwarded)
            .await
            .unwrap_err()
            .is_code(ErrorCode::PermissionDenied));
        if let Some(server) = server {
            server.close().await;
        }
    }
}
