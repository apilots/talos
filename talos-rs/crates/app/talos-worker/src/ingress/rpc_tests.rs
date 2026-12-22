//! Public Harness contract over the library, direct TLS and reverse Connect transports.
use super::{AgentHarnessRpcAdapter, AgentInvocationResourceBinder};
use agent_client::{AgentEnvironmentClient, AgentTlsTrust, RemoteAgentClient};
use agent_pb::agent_harness_rpc_server::AgentHarnessRpcServer;
use agent_protocol::{
    AgentHarness, AgentProgressEventReceiver, AgentRunExecution, AgentRunParams,
    AgentRunSettlementReceiver, LeaseValidity, NodeAuth, Registration, SessionExecutionState,
    SessionHistoryCursor,
};
use std::sync::{atomic::Ordering, Arc, RwLock};
use std::time::Duration;
use talos_agent::{AgentHarnessServices, AgentRunSettlement};
use talos_agent_api::{AgentInterruptOutcome, AgentTurnRef};
use talos_config::{Config, TalosPaths, WorkspaceDefinition};
use talos_error::ErrorCode;
use talos_service::create_agent_harness;
use talos_service::turn_test_support::{
    context, deliver_input, input_params, interrupt_params, open_journal, run_params,
    session_params, start_live, FakeMode, FakeProvider, TEST_AGENT_ID,
};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use tonic::transport::{server::Router, Identity, Server, ServerTlsConfig};

#[path = "acp_tests.rs"]
mod acp;
#[path = "rpc_connect_tests.rs"]
mod connect;
#[path = "rpc_replay_tests.rs"]
mod replay;
#[path = "rpc_retirement_tests.rs"]
mod retirement;
#[path = "rpc_session_send_tests.rs"]
mod session_send;

fn config(home: &std::path::Path) -> Arc<RwLock<Config>> {
    config_with_workspace(home, "/tmp")
}

fn config_with_workspace(
    home: &std::path::Path,
    workspace_root: impl AsRef<std::path::Path>,
) -> Arc<RwLock<Config>> {
    Arc::new(RwLock::new(
        Config::default()
            .with_runtime_paths(TalosPaths::from_home(home.to_owned()))
            .with_workspace_definition(WorkspaceDefinition::new(
                "workspace-1",
                workspace_root.as_ref(),
            )),
    ))
}

fn embedded_auth() -> NodeAuth {
    NodeAuth {
        node_id: "embedded".into(),
        token: "private-process-credential".into(),
    }
}

fn embedded_pb_auth() -> Option<agent_pb::NodeAuth> {
    Some(agent_protocol::node_pb::encode_auth(embedded_auth()))
}

async fn drain_finished(
    mut events: AgentProgressEventReceiver,
    settlement: AgentRunSettlementReceiver,
) -> Result<(), talos_error::TalosError> {
    while events.recv().await.is_some() {}
    match settlement.recv().await.unwrap() {
        AgentRunSettlement::Finished { result, .. } => result,
        _ => panic!("expected finished settlement"),
    }
}

async fn wait_until<F, Fut>(mut ready: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    tokio::time::timeout(Duration::from_secs(5), async {
        while !ready().await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

async fn expect_start_error(
    client: &RemoteAgentClient,
    params: AgentRunParams,
    expected: ErrorCode,
    msg: &str,
) {
    let error = client.start(params).await.err().expect(msg);
    assert!(error.is_code(expected));
}

async fn start_and_release_one(
    client: &RemoteAgentClient,
    provider: &FakeProvider,
    params: AgentRunParams,
) -> AgentRunSettlement {
    let run = client.start(params).await.unwrap();
    run.admission.permit.consume().await.unwrap();
    provider.wait_started().await;
    provider.release.notify_one();
    run.settlement.recv().await.unwrap()
}

fn auth() -> NodeAuth {
    NodeAuth {
        node_id: "node-1".into(),
        token: "lease-secret".into(),
    }
}

fn register(adapter: &AgentHarnessRpcAdapter, seconds: u32) {
    register_as(adapter, seconds, "user-1");
}

fn register_as(adapter: &AgentHarnessRpcAdapter, seconds: u32, owner: &str) {
    adapter
        .install_registration(
            Registration {
                lease_token: auth().token,
                validity: LeaseValidity {
                    expires_at: seconds.into(),
                    server_at: 0,
                },
                owner_user_id: owner.into(),
            },
            Instant::now() + Duration::from_secs(seconds.into()),
        )
        .unwrap();
}

struct TlsServer {
    // Connect may stop listening before its worker records the final settlement.
    _home: tempfile::TempDir,
    endpoint: String,
    pem: Vec<u8>,
    stop: CancellationToken,
    task: tokio::task::JoinHandle<()>,
}

impl TlsServer {
    async fn start(home: tempfile::TempDir, routes: impl FnOnce(&mut Server) -> Router) -> Self {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let certificate =
            rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string()]).unwrap();
        let pem = certificate.cert.pem().into_bytes();
        let identity = Identity::from_pem(&pem, certificate.signing_key.serialize_pem());
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = socket.local_addr().unwrap();
        let endpoint = format!("https://{address}");
        let router = routes(
            &mut Server::builder()
                .tls_config(ServerTlsConfig::new().identity(identity))
                .unwrap(),
        );
        let stop = CancellationToken::new();
        let server_stop = stop.clone();
        let task = tokio::spawn(async move {
            router
                .serve_with_incoming_shutdown(
                    tokio_stream::wrappers::TcpListenerStream::new(socket),
                    server_stop.cancelled(),
                )
                .await
                .unwrap();
        });
        Self {
            _home: home,
            endpoint,
            pem,
            stop,
            task,
        }
    }

    fn trust(&self) -> AgentTlsTrust {
        AgentTlsTrust::Certificate(self.pem.clone())
    }

    async fn client(&self, auth: NodeAuth) -> RemoteAgentClient {
        RemoteAgentClient::connect(&self.endpoint, self.trust(), TEST_AGENT_ID.into(), auth)
            .await
            .unwrap()
    }

    async fn close(self) {
        self.stop.cancel();
        self.task.await.unwrap();
    }

    async fn assert_unavailable(endpoint: &str, pem: Vec<u8>) {
        for result in [
            RemoteAgentClient::connect(
                endpoint,
                AgentTlsTrust::Certificate(pem.clone()),
                TEST_AGENT_ID.into(),
                auth(),
            )
            .await
            .map(|_| ()),
            AgentEnvironmentClient::connect(endpoint, AgentTlsTrust::Certificate(pem), auth())
                .await
                .map(|_| ()),
        ] {
            assert!(result.unwrap_err().is_code(ErrorCode::ServiceUnavailable));
        }
    }
}

async fn server(provider: &FakeProvider) -> (RemoteAgentClient, AgentHarnessRpcAdapter, TlsServer) {
    let home = tempfile::tempdir().unwrap();
    let harness = create_agent_harness(
        TEST_AGENT_ID.into(),
        provider.clone(),
        open_journal(home.path()).await,
        Default::default(),
    );
    serve(home, harness, None, "/tmp".into()).await
}

async fn serve(
    home: tempfile::TempDir,
    harness: Arc<dyn AgentHarness>,
    binder: Option<AgentInvocationResourceBinder>,
    workspace_root: std::path::PathBuf,
) -> (RemoteAgentClient, AgentHarnessRpcAdapter, TlsServer) {
    let adapter = AgentHarnessRpcAdapter::new(crate::ingress::WorkerExecution::new(
        auth().node_id,
        config_with_workspace(home.path(), workspace_root),
        vec![(TEST_AGENT_ID.into(), harness)],
    ));
    let adapter = match binder {
        Some(binder) => adapter.with_resource_binder(binder),
        None => adapter,
    };
    register(&adapter, 90);
    let server = TlsServer::start(home, |builder| {
        builder.add_service(AgentHarnessRpcServer::new(adapter.clone()))
    })
    .await;
    (server.client(auth()).await, adapter, server)
}

async fn execution_state(client: &dyn AgentHarness) -> SessionExecutionState {
    client
        .read_session_execution_state(session_params())
        .await
        .unwrap()
        .unwrap()
}

async fn commit_received_settlement(
    client: &RemoteAgentClient,
    settlement: AgentRunSettlement,
) -> SessionHistoryCursor {
    let AgentRunSettlement::Finished { event, .. } = settlement else {
        panic!("expected terminal settlement");
    };
    let history_cursor = SessionHistoryCursor {
        history_generation: 0,
        completed_turn_id: Some(event.identity.turn_id.clone()),
        completed_event_sequence: event.sequence,
    };
    let state = execution_state(client).await;
    assert_eq!(state.history_cursor, history_cursor);
    history_cursor
}

async fn compact_after_turn(
    client: &RemoteAgentClient,
    settlement: AgentRunSettlementReceiver,
    turn: &str,
) -> SessionHistoryCursor {
    let history_cursor = commit_received_settlement(client, settlement.recv().await.unwrap()).await;
    let mut compact_context = context(AgentTurnRef::new("session-1", turn));
    compact_context.history_cursor = Some(history_cursor);
    let compact = client.compact_session(compact_context).await.unwrap();
    compact.admission.permit.consume().await.unwrap();
    commit_received_settlement(client, compact.settlement.recv().await.unwrap()).await
}

async fn clear_close_and_shutdown(
    client: &RemoteAgentClient,
    provider: &FakeProvider,
    history_cursor: SessionHistoryCursor,
) {
    client
        .clear_session(session_params(), history_cursor.clone())
        .await
        .unwrap();
    assert!(provider.clear_called.swap(false, Ordering::AcqRel));
    client
        .clear_session(session_params(), history_cursor.clone())
        .await
        .unwrap();
    assert!(!provider.clear_called.load(Ordering::Acquire));
    let cleared = execution_state(client).await.history_cursor;
    assert_eq!(
        cleared.history_generation,
        history_cursor.history_generation + 1
    );
    client
        .close_session(session_params(), cleared)
        .await
        .unwrap();
    assert!(provider.close_called.load(Ordering::Acquire));
    client.shutdown(Duration::from_secs(5)).await.unwrap();
    assert!(provider.shutdown_called.load(Ordering::Acquire));
}

async fn assert_large_history(mut run: AgentRunExecution) {
    run.admission.permit.consume().await.unwrap();
    let mut completed = 0;
    while let Some(event) = run.events.recv().await {
        if matches!(
            event.payload,
            talos_agent_api::AgentEventPayload::MessageCompleted(_)
        ) {
            completed += 1;
        }
    }
    assert_eq!(completed, 12);
    assert!(matches!(
        run.settlement.recv().await.unwrap(),
        AgentRunSettlement::Finished { result: Ok(()), .. }
    ));
}

#[tokio::test]
async fn rpc_delivers_terminal_settlement_after_large_progress_history() {
    let (client, _, server) = server(&FakeProvider::new(FakeMode::LargeHistory)).await;
    tokio::time::timeout(Duration::from_secs(20), async {
        let run = client
            .start(run_params(
                AgentTurnRef::new("session-1", "turn-1"),
                "message-1",
            ))
            .await
            .unwrap();
        assert_large_history(run).await;
    })
    .await
    .unwrap();
    server.close().await;
}

#[tokio::test]
async fn direct_and_tls_rpc_use_the_same_paused_harness_execution() {
    let provider = FakeProvider::new(FakeMode::Release);
    let home = tempfile::tempdir().unwrap();
    let harness = create_agent_harness(
        TEST_AGENT_ID.into(),
        provider.clone(),
        open_journal(home.path()).await,
        AgentHarnessServices {
            generate_title: Some(Arc::new(|params| {
                Box::pin(async move {
                    assert_eq!(params.session, session_params());
                    assert_eq!(params.identity, AgentTurnRef::new("session-1", "turn-1"));
                    Ok(Some(agent_protocol::AgentSessionTitleResult {
                        outcome: agent_protocol::AgentSessionTitleOutcome::Failed {
                            error: talos_error::TalosError::new(
                                ErrorCode::ServiceUnavailable,
                                "Session title generation is unavailable on this Worker.",
                            )
                            .to_api_error(),
                        },
                        model_usage: None,
                    }))
                })
            })),
            ..Default::default()
        },
    );
    let identity = AgentTurnRef::new("session-1", "turn-1");
    let direct = harness
        .start(run_params(identity.clone(), "message-1"))
        .await
        .unwrap();
    assert!(!provider.started.load(Ordering::Acquire));
    let direct_sequences = direct
        .admission
        .events
        .iter()
        .map(|event| event.sequence)
        .collect::<Vec<_>>();
    direct.admission.permit.consume().await.unwrap();
    provider.wait_started().await;
    provider.release.notify_waiters();
    assert!(matches!(
        direct.settlement.recv().await.unwrap(),
        AgentRunSettlement::Finished { .. }
    ));

    let (client, _, server) = serve(home, harness, None, "/tmp".into()).await;
    let remote = client
        .start(run_params(identity.clone(), "message-1"))
        .await
        .unwrap();
    assert_eq!(
        remote
            .admission
            .events
            .iter()
            .map(|event| event.sequence)
            .collect::<Vec<_>>(),
        direct_sequences
    );
    remote.admission.permit.consume().await.unwrap();
    provider.wait_started().await;
    provider.release.notify_waiters();
    let _ = drain_finished(remote.events, remote.settlement).await;
    let title = client
        .generate_session_title(agent_protocol::AgentSessionTitleParams {
            session: session_params(),
            identity,
            mode: agent_protocol::AgentSessionTitleMode::Generate,
        })
        .await
        .unwrap()
        .unwrap();
    assert!(title.model_usage.is_none());
    assert!(
        matches!(title.outcome, agent_protocol::AgentSessionTitleOutcome::Failed { error } if error.code == talos_error::ErrorCode::ServiceUnavailable)
    );
    server.close().await;
}

#[tokio::test]
async fn rpc_input_commit_and_new_client_interrupt_keep_cleanup_conservative() {
    let provider = FakeProvider::new(FakeMode::Input);
    let (client, _, server) = server(&provider).await;
    let identity = AgentTurnRef::new("session-1", "turn-input");
    let (events, settlement) = start_live(
        &client,
        &provider,
        run_params(identity.clone(), "message-1"),
    )
    .await;
    let new_client = server.client(auth()).await;
    let error = new_client
        .interrupt(interrupt_params(identity.clone()))
        .await
        .unwrap_err();
    assert!(error.is_code(ErrorCode::Conflict));

    deliver_input(&client, &provider, input_params(&identity, "message-2")).await;
    assert!(provider.input_received.load(Ordering::Acquire));
    let _ = drain_finished(events, settlement).await;
    server.close().await;
}

#[tokio::test]
async fn tls_rpc_management_and_interrupt_preserve_harness_outcomes() {
    let provider = FakeProvider::new(FakeMode::Release);
    let (client, _, server) = server(&provider).await;
    let identity = AgentTurnRef::new("session-1", "turn-management");
    let (_events, settlement) = start_live(
        &client,
        &provider,
        run_params(identity.clone(), "message-1"),
    )
    .await;
    assert_eq!(
        client.interrupt(interrupt_params(identity)).await.unwrap(),
        AgentInterruptOutcome::Cancelled
    );
    let history_cursor = compact_after_turn(&client, settlement, "compact-1").await;
    assert!(client
        .clear_session(session_params(), Default::default())
        .await
        .unwrap_err()
        .is_code(ErrorCode::EventCursorExpired));
    assert!(client
        .close_session(session_params(), Default::default())
        .await
        .unwrap_err()
        .is_code(ErrorCode::EventCursorExpired));
    assert!(!provider.clear_called.load(Ordering::Acquire));
    assert!(!provider.close_called.load(Ordering::Acquire));
    clear_close_and_shutdown(&client, &provider, history_cursor).await;
    server.close().await;
}

#[tokio::test]
async fn revoked_lease_stops_a_live_rpc_without_reporting_completion() {
    let provider = FakeProvider::new(FakeMode::Release);
    let (client, adapter, server) = server(&provider).await;
    let identity = AgentTurnRef::new("session-1", "turn-revoked");
    let (_events, settlement) =
        start_live(&client, &provider, run_params(identity, "message-1")).await;
    adapter.clear_registration();
    let error = settlement.recv().await.unwrap_err();
    assert!(error.is_code(ErrorCode::ServiceUnavailable));
    server.close().await;
}

#[tokio::test]
async fn local_host_execution_survives_cloud_lease_revocation_and_reconnect_drain() {
    let provider = FakeProvider::new(FakeMode::Release);
    let (_, adapter, server) = server(&provider).await;
    let local_auth = NodeAuth {
        node_id: "node-1".into(),
        token: "private-host-credential".into(),
    };
    adapter.execution().install_local_auth(&local_auth).unwrap();
    let cloud_auth = NodeAuth {
        node_id: uuid::Uuid::new_v4().to_string(),
        token: "cloud-lease-secret".into(),
    };
    adapter
        .install_node_registration(
            &cloud_auth.node_id,
            Registration {
                lease_token: cloud_auth.token.clone(),
                owner_user_id: "user-1".into(),
                validity: LeaseValidity {
                    expires_at: 120,
                    server_at: 0,
                },
            },
            Instant::now() + Duration::from_secs(120),
        )
        .unwrap();
    for auth in [
        NodeAuth {
            node_id: cloud_auth.node_id.clone(),
            token: local_auth.token.clone(),
        },
        NodeAuth {
            node_id: local_auth.node_id.clone(),
            token: cloud_auth.token.clone(),
        },
    ] {
        assert!(adapter
            .validate_connection_auth(&auth)
            .unwrap_err()
            .is_code(ErrorCode::Unauthenticated));
    }
    let remote = server.client(cloud_auth).await;
    let local = server.client(local_auth).await;
    let (_events, settlement) = start_live(
        &local,
        &provider,
        run_params(AgentTurnRef::new("session-1", "local-turn"), "message-1"),
    )
    .await;
    adapter.clear_registration();
    adapter.drain_disconnected().await.unwrap();
    expect_start_error(
        &remote,
        run_params(AgentTurnRef::new("session-2", "remote-turn"), "message-2"),
        ErrorCode::Unauthenticated,
        "revoked cloud credential was accepted",
    )
    .await;
    provider.release.notify_waiters();
    let AgentRunSettlement::Finished { result, .. } = settlement.recv().await.unwrap() else {
        panic!("local Turn did not finish");
    };
    assert!(result.is_ok());
    adapter.execution().clear_local_auth();
    expect_start_error(
        &local,
        run_params(AgentTurnRef::new("session-3", "closed-host"), "message-3"),
        ErrorCode::Unauthenticated,
        "closed host credential was accepted",
    )
    .await;
    server.close().await;
}

#[tokio::test]
async fn progress_crosses_tls_and_lease_renewal_preserves_the_live_turn() {
    let provider = FakeProvider::new(FakeMode::ProgressThenRelease);
    let (client, adapter, server) = server(&provider).await;
    let identity = AgentTurnRef::new("session-1", "turn-progress");
    let (mut events, settlement) =
        start_live(&client, &provider, run_params(identity, "message-1")).await;
    let progress = tokio::time::timeout(Duration::from_secs(2), events.recv())
        .await
        .unwrap();
    let mut last_sequence = progress.expect("live progress").sequence;
    register(&adapter, 180);
    provider.release.notify_waiters();
    while let Some(event) = events.recv().await {
        assert_eq!(event.sequence, last_sequence + 1);
        last_sequence = event.sequence;
    }
    let AgentRunSettlement::Finished { event, result, .. } = settlement.recv().await.unwrap()
    else {
        panic!("expected a finished Turn");
    };
    assert!(result.is_ok());
    assert_eq!(event.sequence, last_sequence + 1);
    server.close().await;
}

#[tokio::test]
async fn rpc_rejects_wrong_lease_and_dropped_admission_has_no_provider_effect() {
    let provider = FakeProvider::new(FakeMode::Release);
    let (client, _, server) = server(&provider).await;
    let untrusted = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()])
        .unwrap()
        .cert
        .pem()
        .into_bytes();
    TlsServer::assert_unavailable(&server.endpoint, untrusted).await;
    let wrong = server
        .client(NodeAuth {
            token: "wrong-token".into(),
            ..auth()
        })
        .await;
    let identity = AgentTurnRef::new("session-1", "turn-drop");
    let error = wrong
        .message_queue(
            context(identity.clone()),
            agent_protocol::QueueCommand::List,
        )
        .await
        .unwrap_err();
    assert!(error.is_code(ErrorCode::Unauthenticated));
    let error = wrong
        .start(run_params(identity.clone(), "message-1"))
        .await
        .err()
        .unwrap();
    assert!(error.is_code(ErrorCode::Unauthenticated));
    let execution = client
        .start(run_params(identity, "message-1"))
        .await
        .unwrap();
    drop(execution);
    wait_until(|| async { execution_state(&client).await.coordinator_id.is_none() }).await;
    assert!(!provider.started.load(Ordering::Acquire));

    let settlement = start_and_release_one(
        &client,
        &provider,
        run_params(AgentTurnRef::new("session-1", "base"), "base"),
    )
    .await;
    let history_cursor = commit_received_settlement(&client, settlement).await;

    let shared = execution_state(&client).await;
    provider.started.store(false, Ordering::Release);
    let other = client
        .clone()
        .with_coordinator_id(uuid::Uuid::new_v4().to_string())
        .unwrap();
    let mut attempted = run_params(
        AgentTurnRef::new("session-1", "abandoned"),
        "must not execute",
    );
    attempted.context.history_cursor = Some(history_cursor.clone());
    drop(other.start(attempted).await.unwrap());
    wait_until(|| async { execution_state(&client).await == shared }).await;
    assert!(!provider.started.load(Ordering::Acquire));
    drop(other);

    let mut retry = run_params(
        AgentTurnRef::new("session-1", "retry"),
        "original coordinator continues",
    );
    retry.context.history_cursor = Some(history_cursor);
    assert!(matches!(
        start_and_release_one(&client, &provider, retry).await,
        AgentRunSettlement::Finished { .. }
    ));
    let endpoint = server.endpoint.clone();
    let pem = server.pem.clone();
    server.close().await;
    TlsServer::assert_unavailable(&endpoint, pem).await;
}

#[tokio::test]
async fn rpc_input_admission_survives_provider_delivery_rejection() {
    let provider = FakeProvider::new(FakeMode::RejectInput);
    let (client, _, server) = server(&provider).await;
    let identity = AgentTurnRef::new("session-1", "turn-reject-input");
    let (_events, settlement) = start_live(
        &client,
        &provider,
        run_params(identity.clone(), "message-1"),
    )
    .await;
    let input = client
        .submit_input(input_params(&identity, "message-2"))
        .await
        .unwrap();
    input.permit.consume().await.unwrap();
    assert!(matches!(
        settlement.recv().await.unwrap(),
        AgentRunSettlement::Finished { result: Err(_), .. }
    ));
    server.close().await;
}

async fn library_client(
    mode: FakeMode,
) -> (
    tempfile::TempDir,
    FakeProvider,
    AgentHarnessRpcAdapter,
    Arc<dyn AgentHarness>,
) {
    library_client_with_binder(mode, None).await
}

async fn library_client_with_binder(
    mode: FakeMode,
    binder: Option<AgentInvocationResourceBinder>,
) -> (
    tempfile::TempDir,
    FakeProvider,
    AgentHarnessRpcAdapter,
    Arc<dyn AgentHarness>,
) {
    let home = tempfile::tempdir().unwrap();
    let (provider, adapter, client) = library_client_in(home.path(), mode, binder).await;
    (home, provider, adapter, client)
}

async fn library_client_in(
    home: &std::path::Path,
    mode: FakeMode,
    binder: Option<AgentInvocationResourceBinder>,
) -> (FakeProvider, AgentHarnessRpcAdapter, Arc<dyn AgentHarness>) {
    let provider = FakeProvider::new(mode);
    let durable = create_agent_harness(
        TEST_AGENT_ID.into(),
        provider.clone(),
        open_journal(home).await,
        Default::default(),
    );
    let execution = crate::ingress::WorkerExecution::new(
        "embedded".into(),
        config(home),
        vec![(TEST_AGENT_ID.into(), durable)],
    );

    let auth = embedded_auth();
    execution.install_local_auth(&auth).unwrap();
    let adapter = AgentHarnessRpcAdapter::new(execution.clone());
    let adapter = match &binder {
        Some(binder) => adapter.with_resource_binder(binder.clone()),
        None => adapter,
    };
    let client = execution
        .local_harness(
            TEST_AGENT_ID.into(),
            auth,
            uuid::Uuid::new_v4().to_string(),
            Arc::new(move |auth, session| match &binder {
                Some(binder) => binder(auth, session, None),
                None => Box::pin(async { Ok(Box::new(()) as Box<dyn Send>) }),
            }),
        )
        .unwrap();
    (provider, adapter, client)
}

#[tokio::test]
async fn foreign_read_preserves_pending_admission_and_observes_the_next_handoff() {
    let (home, _, _, first) = library_client(FakeMode::LargeHistory).await;
    let (_, _, second) = library_client_in(home.path(), FakeMode::LargeHistory, None).await;
    let mut previous: Option<AgentTurnRef> = None;
    for (writer, reader, turn) in [(&first, &second, "first"), (&second, &first, "second")] {
        let identity = AgentTurnRef::new("session-1", turn);
        let run = writer
            .start(run_params(identity.clone(), turn))
            .await
            .unwrap();
        // The marker exists, but the admission permit has not committed any journal facts.
        let read = execution_state(reader.as_ref()).await;
        assert_eq!(read.active_turn.as_ref(), Some(&identity));
        assert!(!read.handoff_ready);
        assert_eq!(
            read.history_cursor.completed_turn_id.as_ref(),
            previous.as_ref().map(|id| &id.turn_id)
        );
        assert!(
            matches!(reader.start(run_params(AgentTurnRef::new("session-1", "contender"), "unexpected")).await, Err(error) if error.is_code(ErrorCode::SessionHeld))
        );
        run.admission.permit.consume().await.unwrap();
        drain_finished(run.events, run.settlement).await.unwrap();
        previous = Some(identity);
    }
    let read = execution_state(first.as_ref()).await;
    assert!(read.active_turn.is_none() && read.handoff_ready);
    assert_eq!(
        read.history_cursor.completed_turn_id.as_deref(),
        Some("second")
    );
}

#[tokio::test]
async fn library_admission_preserves_the_gate_and_large_history_without_rpc() {
    let (_home, provider, adapter, client) = library_client(FakeMode::LargeHistory).await;
    let identity = AgentTurnRef::new("session-1", "large-local");
    let params = run_params(identity.clone(), "large-input");
    let execution = client.start(params).await.unwrap();
    assert!(!provider.started.load(Ordering::Acquire));
    assert!(
        matches!(client.start(run_params(identity, "overlap")).await, Err(error) if error.is_code(ErrorCode::ActiveTurnRunning))
    );
    assert_large_history(execution).await;
    client.shutdown(Duration::from_secs(2)).await.unwrap();
    assert!(provider.shutdown_called.load(Ordering::Acquire));
    adapter.execution().clear_local_auth();
    assert!(client
        .read_session_execution_state(session_params())
        .await
        .is_err());
}

#[tokio::test]
async fn library_live_input_stays_paused_until_its_permit_is_consumed() {
    let (_home, provider, _adapter, client) = library_client(FakeMode::Input).await;
    let identity = AgentTurnRef::new("session-1", "local-input");
    let (events, settlement) = start_live(
        client.as_ref(),
        &provider,
        run_params(identity.clone(), "first"),
    )
    .await;
    deliver_input(
        client.as_ref(),
        &provider,
        input_params(&identity, "second"),
    )
    .await;
    drain_finished(events, settlement).await.unwrap();
    assert!(provider.input_received.load(Ordering::Acquire));
    client.shutdown(Duration::from_secs(2)).await.unwrap();
}

#[tokio::test]
async fn rpc_interrupt_coordinator_gate_remains_a_preflight_status() {
    use agent_pb::agent_harness_rpc_server::AgentHarnessRpc;
    let (_home, provider, adapter, client) = library_client(FakeMode::Release).await;
    let identity = AgentTurnRef::new("session-1", "turn-preflight");
    let (mut events, _settlement) = start_live(
        client.as_ref(),
        &provider,
        run_params(identity.clone(), "message-1"),
    )
    .await;
    let result = AgentHarnessRpc::interrupt(
        &adapter,
        tonic::Request::new(agent_pb::InterruptRequest {
            auth: embedded_pb_auth(),
            params: Some(agent_protocol::harness_pb::encode_interrupt_params(
                interrupt_params(identity),
            )),
            caller: Some(agent_pb::CoordinatorCallContext {
                coordinator_id: uuid::Uuid::new_v4().to_string(),
                ..Default::default()
            }),
        }),
    )
    .await;
    adapter.execution().clear_local_auth();
    while events.recv().await.is_some() {}
    let status = result.expect_err("coordinator gate must reject before returning an RPC payload");
    assert!(agent_protocol::error_pb::decode_status(status).is_code(ErrorCode::Conflict));
}

fn library_input_request(
    identity: AgentTurnRef,
    coordinator_id: String,
) -> agent_pb::SubmitInputRequest {
    agent_pb::SubmitInputRequest {
        auth: embedded_pb_auth(),
        params: Some(agent_pb::SubmitInputParams {
            body: Some(agent_pb::submit_input_params::Body::Input(Box::new(
                agent_protocol::harness_pb::encode_input_params(input_params(&identity, "input-1"))
                    .unwrap(),
            ))),
        }),
        caller: Some(agent_pb::CoordinatorCallContext {
            coordinator_id,
            ..Default::default()
        }),
    }
}

#[tokio::test]
async fn rpc_input_gate_rejects_before_opening_a_connect_response() {
    let (_home, _provider, adapter, _client) = library_client(FakeMode::Release).await;
    let request = library_input_request(
        AgentTurnRef::new("session-1", "absent"),
        uuid::Uuid::new_v4().to_string(),
    );
    let result = adapter
        .dispatch_connect(Box::pin(tokio_stream::iter(vec![Ok(
            agent_pb::worker_rpc_call::Request::SubmitInput(Box::new(request)),
        )])))
        .await;
    let status = match result {
        Err(status) => status,
        Ok(_) => panic!("absent-Turn gate must reject before opening a response stream"),
    };
    assert!(
        agent_protocol::error_pb::decode_status(status).is_code(ErrorCode::RunCleanupUnconfirmed)
    );
}

#[tokio::test]
async fn rpc_input_harness_rejection_remains_a_failure_payload() {
    use tokio_stream::StreamExt;
    let (_home, provider, adapter, client) = library_client(FakeMode::Release).await;
    let identity = AgentTurnRef::new("session-1", "turn-input-failure");
    let (events, settlement) = start_live(
        client.as_ref(),
        &provider,
        run_params(identity.clone(), "message-1"),
    )
    .await;
    let peer = execution_state(client.as_ref())
        .await
        .coordinator_id
        .unwrap();
    let mut request = library_input_request(identity.clone(), peer);
    let Some(agent_pb::submit_input_params::Body::Input(params)) = request
        .params
        .as_mut()
        .and_then(|params| params.body.as_mut())
    else {
        unreachable!()
    };
    // Valid wire message and active gate, but rejected by Harness input semantics.
    params.input.as_mut().unwrap().turn_id = "another-turn".into();
    let mut response = adapter
        .dispatch_connect(Box::pin(tokio_stream::iter(vec![Ok(
            agent_pb::worker_rpc_call::Request::SubmitInput(Box::new(request)),
        )])))
        .await
        .expect("Harness rejection is not a preflight Status");
    let agent_pb::worker_rpc_result::Response::Input(response) =
        response.next().await.unwrap().unwrap()
    else {
        panic!("expected an input response");
    };
    let Some(agent_pb::input_response::Result::Failure(failure)) = response.result else {
        panic!("Harness input validation must remain a failure payload");
    };
    assert!(agent_protocol::error_pb::decode_failure(failure)
        .unwrap()
        .is_code(ErrorCode::InvalidRequest));
    client.interrupt(interrupt_params(identity)).await.unwrap();
    let _ = drain_finished(events, settlement).await;
}

#[tokio::test]
async fn rpc_shutdown_keeps_lookup_status_distinct_from_operation_failure() {
    use agent_pb::agent_harness_rpc_server::AgentHarnessRpc;
    let (_home, provider, adapter, client) = library_client(FakeMode::Release).await;
    let request = |agent_id: &str, timeout_ms| {
        tonic::Request::new(agent_pb::ShutdownRequest {
            auth: embedded_pb_auth(),
            params: Some(agent_pb::ShutdownParams {
                agent_id: agent_id.into(),
                timeout_ms,
            }),
        })
    };
    let missing = AgentHarnessRpc::shutdown(&adapter, request("missing-agent", 50))
        .await
        .expect_err("Harness lookup is RPC preflight");
    assert!(agent_protocol::error_pb::decode_status(missing).is_code(ErrorCode::ResourceNotFound));

    let (events, settlement) = start_live(
        client.as_ref(),
        &provider,
        run_params(AgentTurnRef::new("session-1", "turn-shutdown"), "message-1"),
    )
    .await;
    // A real active operation and zero deadline deterministically fail inside Harness.
    let response = AgentHarnessRpc::shutdown(&adapter, request(TEST_AGENT_ID, 0))
        .await
        .expect("actual shutdown errors remain payload-framed")
        .into_inner();
    let Some(agent_pb::empty_response::Result::Failure(failure)) = response.result else {
        panic!("expected shutdown Timeout payload")
    };
    assert!(agent_protocol::error_pb::decode_failure(failure)
        .unwrap()
        .is_code(ErrorCode::Timeout));

    // Failed shutdown must retain this instance so a later drain can finish it.
    let response = AgentHarnessRpc::shutdown(&adapter, request(TEST_AGENT_ID, 2_000))
        .await
        .unwrap()
        .into_inner();
    assert!(matches!(
        response.result,
        Some(agent_pb::empty_response::Result::Completed(_))
    ));
    assert!(provider.shutdown_called.load(Ordering::Acquire));
    let _ = drain_finished(events, settlement).await;
    let removed = AgentHarnessRpc::shutdown(&adapter, request(TEST_AGENT_ID, 50))
        .await
        .expect_err("successful shutdown removes the exact Harness instance");
    assert!(agent_protocol::error_pb::decode_status(removed).is_code(ErrorCode::ResourceNotFound));
}

#[tokio::test]
async fn library_and_tls_queue_retain_input_while_a_turn_runs() {
    use agent_protocol::QueueCommand;
    async fn exercise(client: &dyn AgentHarness, provider: &FakeProvider) {
        let params = run_params(AgentTurnRef::new("session-1", "turn-1"), "message-1");
        let mut context = params.context.clone();
        context.turn_id.clear();
        let (events, settlement) = start_live(client, provider, params).await;
        let input = talos_types::AgentUserInput {
            content: vec![talos_types::AgentUserContent::Text {
                text: "next".into(),
            }],
        };
        let added = client
            .message_queue(context.clone(), QueueCommand::Add(input.clone()))
            .await
            .unwrap();
        assert!(added.active && added.started.is_none());
        let error = client
            .message_queue(context.clone(), QueueCommand::RefreshBinding)
            .await
            .unwrap_err();
        assert!(error.is_code(ErrorCode::ActiveTurnRunning));
        let listed = client
            .message_queue(context.clone(), QueueCommand::List)
            .await
            .unwrap();
        assert_eq!(listed.queue, added.queue);
        assert_eq!(listed.queue.messages[0].input, input);
        let deleted = client
            .message_queue(
                context,
                QueueCommand::Delete(listed.queue.messages[0].id.clone()),
            )
            .await
            .unwrap();
        assert!(deleted.queue.messages.is_empty());
        provider.release.notify_one();
        drain_finished(events, settlement).await.unwrap();
    }
    let (_home, provider, _, local) = library_client(FakeMode::Release).await;
    exercise(local.as_ref(), &provider).await;
    let provider = FakeProvider::new(FakeMode::Release);
    let (remote, _, server) = server(&provider).await;
    exercise(&remote, &provider).await;
    server.close().await;
}

#[tokio::test]
async fn remote_child_import_retries_and_fences_an_unadmitted_child() {
    let home = tempfile::tempdir().unwrap();
    let journal = open_journal(home.path()).await;
    let harness = create_agent_harness(
        TEST_AGENT_ID.into(),
        FakeProvider::new(FakeMode::Release),
        journal.clone(),
        Default::default(),
    );
    let execution = crate::ingress::WorkerExecution::new(
        auth().node_id,
        config(home.path()),
        vec![(TEST_AGENT_ID.into(), harness)],
    )
    .with_execution_store(journal.clone());
    let adapter = AgentHarnessRpcAdapter::new(execution);
    register(&adapter, 90);
    let server = TlsServer::start(home, |builder| {
        builder.add_service(AgentHarnessRpcServer::new(adapter))
    })
    .await;
    let remote = server.client(auth()).await;
    let root = session_params();
    let child = agent_protocol::ChildSession {
        subagent: talos_types::SubagentRef {
            session_id: "child".into(),
            path: "/root/child".parse().unwrap(),
            parent: AgentTurnRef::new(&root.session_id, "turn"),
        },
        agent_id: TEST_AGENT_ID.into(),
        model_selection: None,
        last_activity: 1,
        created_at: 1,
    };
    for _ in 0..2 {
        remote
            .import_subagents(root.clone(), vec![child.clone()])
            .await
            .unwrap();
    }
    assert_eq!(
        journal
            .child_sessions(&root, &root.session_id, None, None)
            .await
            .unwrap(),
        vec![(child.clone(), false)]
    );
    let page = talos_types::SessionSubagentsRequest {
        session_id: root.session_id.clone(),
        cursor: None,
        limit: None,
    };
    assert!(remote
        .session_subagents(root.clone(), page.clone())
        .await
        .unwrap()
        .page
        .data
        .is_empty());
    let mut other = root.clone();
    other.workspace.user_id = "another-user".into();
    assert!(remote
        .session_subagents(other, page)
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    journal
        .discard_subagent(&root, &child.subagent)
        .await
        .unwrap();
    remote
        .import_subagents(root.clone(), vec![child])
        .await
        .unwrap();
    assert!(journal
        .child_sessions(&root, &root.session_id, None, None)
        .await
        .unwrap()
        .is_empty());
    server.close().await;
}

#[path = "rpc_files_tests.rs"]
mod files;

#[path = "../agent/automation/owner_tests.rs"]
mod automation_owner;
