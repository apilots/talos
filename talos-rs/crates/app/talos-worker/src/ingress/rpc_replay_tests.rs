use super::*;
use std::sync::atomic::AtomicUsize;
use talos_service::turn_test_support::response_params;

#[derive(Default)]
struct ResourceCounts {
    bound: AtomicUsize,
    released: AtomicUsize,
}
struct ResourceGuard(Arc<ResourceCounts>);
impl Drop for ResourceGuard {
    fn drop(&mut self) {
        self.0.released.fetch_add(1, Ordering::SeqCst);
    }
}

pub(super) async fn waiting(execution: AgentRunExecution) -> talos_agent_api::AgentEvent {
    let mut execution = execution;
    execution.admission.permit.consume().await.unwrap();
    while execution.events.recv().await.is_some() {}
    let result = execution.settlement.recv().await.unwrap();
    assert!(!format!("{result:?}").contains("continuation-1"));
    let encoded = prost::Message::encode_to_vec(
        &agent_protocol::harness_pb::encode_settlement(result.clone()).unwrap(),
    );
    assert!(!String::from_utf8_lossy(&encoded).contains("continuation-1"));
    match result {
        AgentRunSettlement::WaitingForInput { event, .. } => event,
        result => panic!("expected waiting settlement, got {result:?}"),
    }
}

fn counted_binder() -> (Arc<ResourceCounts>, AgentInvocationResourceBinder) {
    let counts = Arc::new(ResourceCounts::default());
    let observed = counts.clone();
    let binder: AgentInvocationResourceBinder = Arc::new(move |_, _, _| {
        observed.bound.fetch_add(1, Ordering::SeqCst);
        let guard = ResourceGuard(observed.clone());
        Box::pin(async move { Ok(Box::new(guard) as Box<dyn Send>) })
    });
    (counts, binder)
}

#[tokio::test]
async fn live_approval_holds_the_session_until_cancelled() {
    let (home, _, adapter, owner) = library_client(FakeMode::LiveWaiting).await;
    let local = adapter
        .execution()
        .local_environment(embedded_auth())
        .unwrap();
    let (_, _, peer) = library_client_in(home.path(), FakeMode::LiveWaiting, None).await;
    let identity = AgentTurnRef::new("session-1", "approval");
    waiting(
        owner
            .start(run_params(identity.clone(), "question"))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(
        local.local_active_session_ids().await.unwrap(),
        ["session-1"]
    );
    let interrupt = interrupt_params(identity);
    assert!(peer
        .interrupt(interrupt.clone())
        .await
        .unwrap_err()
        .is_code(ErrorCode::SessionHeld));
    assert_eq!(
        owner.interrupt(interrupt).await.unwrap(),
        AgentInterruptOutcome::Cancelled
    );
    let state = execution_state(peer.as_ref()).await;
    assert!(state.active_turn.is_none() && state.handoff_ready);
    assert!(local.local_active_session_ids().await.unwrap().is_empty());
    waiting(
        peer.start(run_params(AgentTurnRef::new("session-1", "next"), "next"))
            .await
            .unwrap(),
    )
    .await;
}

#[tokio::test]
async fn waiting_turn_rejects_new_work_and_allows_a_peer_to_resume() {
    let home = tempfile::tempdir().unwrap();
    let store = open_journal(home.path()).await;
    let config = config(home.path());
    let coordinator = uuid::Uuid::new_v4().to_string();
    let client = || {
        let harness = create_agent_harness(
            TEST_AGENT_ID.into(),
            FakeProvider::new(FakeMode::Waiting),
            store.clone(),
            Default::default(),
        );
        let adapter = crate::ingress::WorkerExecution::new(
            "embedded".into(),
            config.clone(),
            vec![(TEST_AGENT_ID.into(), harness)],
        )
        .with_execution_store(store.clone());
        let auth = NodeAuth {
            node_id: "embedded".into(),
            token: uuid::Uuid::new_v4().to_string(),
        };
        adapter.install_local_auth(&auth).unwrap();
        adapter
            .local_harness(
                TEST_AGENT_ID.into(),
                auth,
                coordinator.clone(),
                Arc::new(|_, _| Box::pin(async { Ok(Box::new(()) as Box<dyn Send>) })),
            )
            .unwrap()
    };
    let owner = client();
    let contender = client();
    let identity = AgentTurnRef::new("session-1", "waiting");
    let command = run_params(identity.clone(), "question");
    let first = waiting(owner.start(command.clone()).await.unwrap()).await;
    let read_history = || {
        owner.read_session_events(agent_protocol::AgentSessionEventsParams {
            session: session_params(),
            after_cursor: None,
            limit: 100,
        })
    };
    let before = read_history().await.unwrap();
    let competing = run_params(AgentTurnRef::new("session-1", "second"), "other-message");
    assert!(
        matches!(contender.start(competing).await, Err(error) if error.is_code(ErrorCode::ActiveTurnRunning))
    );
    let independent = run_params(AgentTurnRef::new("session-2", "independent"), "unrelated");
    waiting(contender.start(independent).await.unwrap()).await;
    assert_eq!(read_history().await.unwrap(), before);
    assert_eq!(
        execution_state(contender.as_ref())
            .await
            .active_turn
            .as_ref(),
        Some(&identity),
        "a peer must preserve a waiting continuation",
    );
    assert_eq!(
        waiting(contender.start(command).await.unwrap()).await,
        first
    );
    let response = response_params(identity, "answer", "action-1");
    waiting(contender.start(response).await.unwrap()).await;
}

#[tokio::test]
async fn waiting_continuation_rebinds_resources_but_exact_replay_does_not() {
    let (counts, binder) = counted_binder();
    let (_home, _provider, _adapter, client) =
        library_client_with_binder(FakeMode::Waiting, Some(binder)).await;
    assert_continuation_resources(client, counts).await;
}

#[tokio::test]
async fn rpc_continuation_rebinds_resources_but_exact_replay_does_not() {
    let home = tempfile::tempdir().unwrap();
    let harness = create_agent_harness(
        TEST_AGENT_ID.into(),
        FakeProvider::new(FakeMode::Waiting),
        open_journal(home.path()).await,
        Default::default(),
    );
    let (counts, binder) = counted_binder();
    let (client, _, server) = serve(home, harness, Some(binder), "/tmp".into()).await;
    assert_continuation_resources(Arc::new(client), counts).await;
    server.close().await;
}

async fn assert_continuation_resources(client: Arc<dyn AgentHarness>, counts: Arc<ResourceCounts>) {
    let identity = AgentTurnRef::new("session-1", "resource-continuation");
    waiting(
        client
            .start(run_params(identity.clone(), "question"))
            .await
            .unwrap(),
    )
    .await;
    let resume = response_params(identity.clone(), "answer", "action-1");
    waiting(client.start(resume.clone()).await.unwrap()).await;
    assert_eq!(
        counts.bound.load(Ordering::SeqCst),
        2,
        "a new continuation must bind its own protected resources"
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        while counts.released.load(Ordering::SeqCst) != 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let mut conflicting = resume.clone();
    conflicting.input.created_at += 1;
    assert!(client
        .start(conflicting)
        .await
        .err()
        .unwrap()
        .is_code(ErrorCode::IdempotencyConflict));
    waiting(client.start(resume).await.unwrap()).await;
    assert_eq!(
        counts.bound.load(Ordering::SeqCst),
        2,
        "an exact committed command replay must not replace resource bindings"
    );
    assert_eq!(counts.released.load(Ordering::SeqCst), 2);
    assert_eq!(
        client.interrupt(interrupt_params(identity)).await.unwrap(),
        AgentInterruptOutcome::Cancelled
    );
    client.shutdown(Duration::from_secs(2)).await.unwrap();
}

#[tokio::test]
async fn waiting_rpc_cancellation_and_failed_continuation_keep_the_original_boundary() {
    let (client, _, server) = server(&FakeProvider::new(FakeMode::Waiting)).await;
    let peer = uuid::Uuid::new_v4().to_string();
    let client = client.with_coordinator_id(peer.clone()).unwrap();
    let identity = AgentTurnRef::new("session-1", "waiting-turn");
    let run = client
        .start(run_params(identity.clone(), "question"))
        .await
        .unwrap();
    run.admission.permit.consume().await.unwrap();
    let AgentRunSettlement::WaitingForInput { .. } = run.settlement.recv().await.unwrap() else {
        panic!("expected waiting settlement");
    };
    let before = execution_state(&client).await;
    let invalid = response_params(identity.clone(), "answer", "wrong-action");
    assert!(
        matches!(client.start(invalid).await, Err(error) if error.is_code(ErrorCode::Conflict))
    );
    assert_eq!(execution_state(&client).await, before);
    assert!(client
        .clear_session(session_params(), Default::default())
        .await
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    let resume = response_params(identity.clone(), "answer", "action-1");
    // Close the actual request stream after admission without a commit frame.
    let channel = tonic::transport::Endpoint::from_shared(server.endpoint.clone())
        .unwrap()
        .tls_config(
            tonic::transport::ClientTlsConfig::new()
                .ca_certificate(tonic::transport::Certificate::from_pem(&server.pem)),
        )
        .unwrap()
        .connect_lazy();
    let first = agent_pb::StartRequest {
        auth: Some(agent_protocol::node_pb::encode_auth(auth())),
        caller: Some(agent_pb::CoordinatorCallContext {
            coordinator_id: peer,
            session: Some(agent_protocol::harness_pb::encode_session_context(
                session_params(),
            )),
            turn_id: Some(identity.turn_id.clone()),
            ..Default::default()
        }),
        params: Some(agent_pb::StartParams {
            body: Some(agent_pb::start_params::Body::Run(Box::new(
                agent_protocol::harness_pb::encode_run_params(resume).unwrap(),
            ))),
        }),
    };
    let mut unfinished = agent_pb::agent_harness_rpc_client::AgentHarnessRpcClient::new(channel)
        .start(tokio_stream::iter([first]))
        .await
        .unwrap()
        .into_inner();
    assert!(matches!(
        unfinished.message().await.unwrap().unwrap().result,
        Some(agent_pb::run_response::Result::Admission(_))
    ));
    assert!(matches!(
        unfinished.message().await.unwrap().unwrap().result,
        Some(agent_pb::run_response::Result::Failure(_))
    ));
    drop(unfinished);
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            match client.interrupt(interrupt_params(identity.clone())).await {
                Ok(AgentInterruptOutcome::Cancelled) => break,
                Err(error) if error.is_code(ErrorCode::RunCleanupUnconfirmed) => {
                    tokio::task::yield_now().await
                }
                result => panic!("waiting cleanup changed: {result:?}"),
            }
        }
    })
    .await
    .unwrap();
    let after = execution_state(&client).await;
    assert!(after.active_turn.is_none());
    assert!(after.handoff_ready);
    assert_eq!(
        after.history_cursor.completed_turn_id.as_deref(),
        Some(identity.turn_id.as_str())
    );
    assert!(client
        .clear_session(session_params(), Default::default())
        .await
        .unwrap_err()
        .is_code(ErrorCode::EventCursorExpired));
    assert!(client
        .interrupt(interrupt_params(identity))
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    server.close().await;
}

#[tokio::test]
async fn bound_turn_finishes_without_a_projection_and_replays_from_the_worker() {
    let (_home, provider, adapter, client) = library_client(FakeMode::Release).await;
    let worker = adapter.execution();
    let peer = uuid::Uuid::new_v4().to_string();
    let auth = embedded_auth();
    let identity = AgentTurnRef::new("session-1", "bound-turn");
    let params = run_params(identity.clone(), "bound-input");
    let initial = worker
        .bind_session(&auth, params.context.clone(), &peer)
        .unwrap();
    assert!(initial.context().turn_id.is_empty());
    let mut updated = params.context.clone();
    updated.permission_mode = None;
    let current = worker.bind_session(&auth, updated, &peer).unwrap();
    let bind: crate::ingress::LocalResourceBinder =
        Arc::new(|_, _| Box::pin(async { Ok(Box::new(()) as Box<dyn Send>) }));
    assert!(matches!(
        initial.start(worker, &auth, params.clone(), bind.clone()).await,
        Err(error) if error.is_code(ErrorCode::Conflict)
    ));
    assert!(!provider.started.load(Ordering::Acquire));
    let run = current.start(worker, &auth, params, bind).await.unwrap();
    run.admission.permit.consume().await.unwrap();
    drop((run.events, run.settlement, current));
    provider.wait_started().await;
    provider.release.notify_one();
    wait_until(|| async {
        let state = execution_state(client.as_ref()).await;
        state.handoff_ready
            && state.history_cursor.completed_turn_id.as_ref() == Some(&identity.turn_id)
    })
    .await;
    let page = client
        .read_session_events(agent_protocol::AgentSessionEventsParams {
            session: session_params(),
            after_cursor: None,
            limit: 32,
        })
        .await
        .unwrap();
    let terminal = page.events.last().unwrap();
    assert_eq!(terminal.event.identity, identity);
    assert!(terminal.settlement.is_some());
}

#[tokio::test]
async fn replaced_session_policy_invalidates_a_paused_worker_admission() {
    let (_home, provider, adapter, _client) = library_client(FakeMode::Release).await;
    let worker = adapter.execution();
    let peer = uuid::Uuid::new_v4().to_string();
    let auth = embedded_auth();
    let params = run_params(AgentTurnRef::new("session-1", "paused"), "user");
    let mut settings = params.context.clone();
    let binding = worker.bind_session(&auth, settings.clone(), &peer).unwrap();
    let run = binding
        .start(
            worker,
            &auth,
            params,
            Arc::new(|_, _| Box::pin(async { Ok(Box::new(()) as Box<dyn Send>) })),
        )
        .await
        .unwrap();
    settings.permission_mode = None;
    let _replacement = worker.bind_session(&auth, settings, &peer).unwrap();
    assert!(run
        .admission
        .permit
        .consume()
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    assert!(!provider.started.load(Ordering::Acquire));
}

#[tokio::test]
async fn tls_retry_checks_only_the_initial_message_of_the_current_generation() {
    let home = tempfile::tempdir().unwrap();
    let journal = open_journal(home.path()).await;
    let provider = FakeProvider::new(FakeMode::Input);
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
    let client = server.client(auth()).await;
    let retry = |source: &str| {
        let mut params = run_params(AgentTurnRef::new("session-1", "retry"), "retry-message");
        params.command = Some(agent_protocol::AgentCommandIdentity {
            command: talos_types::IdempotentCommand::TurnSubmission,
            idempotency_key: "opaque".into(),
            request_id: "request".into(),
            request_hash: String::new(),
        });
        params.intent = agent_protocol::AgentRunIntent::Retry {
            retry_of_message_id: source.into(),
        };
        params
    };
    expect_start_error(
        &client,
        retry("initial"),
        ErrorCode::RetrySourceMismatch,
        "empty journal",
    )
    .await;
    assert!(!provider.started.load(Ordering::Acquire));
    let identity = AgentTurnRef::new("session-1", "original");
    let (events, settlement) =
        start_live(&client, &provider, run_params(identity.clone(), "initial")).await;
    deliver_input(&client, &provider, input_params(&identity, "steer")).await;
    drain_finished(events, settlement).await.unwrap();
    expect_start_error(
        &client,
        retry("steer"),
        ErrorCode::RetrySourceMismatch,
        "steer",
    )
    .await;
    expect_start_error(
        &client,
        retry("initial"),
        ErrorCode::RetrySourceCompleted,
        "completed",
    )
    .await;
    let cursor = execution_state(&client).await.history_cursor;
    client
        .clear_session(session_params(), cursor)
        .await
        .unwrap();
    expect_start_error(
        &client,
        retry("initial"),
        ErrorCode::RetrySourceMismatch,
        "cleared source",
    )
    .await;
    server.close().await;
}

#[tokio::test]
async fn stale_completed_replay_does_not_retain_the_old_turn() {
    let (_home, _, _adapter, client) = library_client(FakeMode::LargeHistory).await;
    let first = run_params(AgentTurnRef::new("session-1", "first"), "first");
    let second = run_params(AgentTurnRef::new("session-1", "second"), "second");
    for params in [first.clone(), second, first] {
        let run = client.start(params).await.unwrap();
        run.admission.permit.consume().await.unwrap();
        drain_finished(run.events, run.settlement).await.unwrap();
    }
    let state = execution_state(client.as_ref()).await;
    assert!(state.active_turn.is_none() && state.handoff_ready);
    assert_eq!(
        state.history_cursor.completed_turn_id.as_deref(),
        Some("second")
    );
    client
        .clear_session(session_params(), state.history_cursor)
        .await
        .unwrap();
}
