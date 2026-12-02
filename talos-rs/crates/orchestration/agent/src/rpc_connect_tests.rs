//! Deterministic carrier regression; real Provider acceptance lives in group 18.
use super::{test_support::*, Harness};
use crate::AgentRunSettlement;
use agent_client::AgentHarnessRpcAdapter;
use agent_client::{AgentExecutionConnection, AgentNodeClient, AgentTlsTrust, RemoteAgentClient};
use agent_pb as pb;
use agent_protocol::{
    AgentHarness, AgentInputParams, AgentInterruptParams, LeaseValidity, NodeAuth, Registration,
};
use std::{
    pin::Pin,
    sync::{atomic::Ordering, Arc},
    time::Duration,
};
use tokio::{
    sync::{mpsc, Semaphore},
    time::Instant,
};
use tokio_stream::{wrappers::ReceiverStream, StreamExt};
use tokio_util::sync::CancellationToken;
use tonic::{
    transport::{Identity, Server, ServerTlsConfig},
    Request, Response, Status, Streaming,
};

struct TitlePause {
    started: Semaphore,
    finish: Semaphore,
}

struct DreamHarness(Arc<dyn AgentHarness>, Option<Arc<TitlePause>>);
impl AgentHarness for DreamHarness {
    fn generate_session_title(
        &self,
        params: agent_protocol::AgentSessionTitleParams,
    ) -> agent_protocol::AgentFuture<
        '_,
        agent_protocol::AgentResult<Option<agent_protocol::AgentSessionTitleResult>>,
    > {
        Box::pin(async move {
            assert_eq!(params.identity.session_id, params.session.session_id);
            if let Some(pause) = &self.1 {
                pause.started.add_permits(1);
                pause.finish.acquire().await.unwrap().forget();
            }
            Ok(Some(agent_protocol::AgentSessionTitleResult {
                outcome: agent_protocol::AgentSessionTitleOutcome::Generated {
                    title: "Worker title".into(),
                },
                model_usage: Some(dream_result().formation.unwrap().model_usage),
            }))
        })
    }

    fn start(
        &self,
        params: agent_protocol::AgentRunParams,
    ) -> agent_protocol::AgentFuture<
        '_,
        agent_protocol::AgentResult<agent_protocol::AgentRunExecution>,
    > {
        self.0.start(params)
    }
    fn submit_input(
        &self,
        params: AgentInputParams,
    ) -> agent_protocol::AgentFuture<'_, agent_protocol::AgentResult<agent_protocol::AgentAdmission>>
    {
        self.0.submit_input(params)
    }
    fn interrupt(
        &self,
        params: AgentInterruptParams,
    ) -> agent_protocol::AgentFuture<
        '_,
        agent_protocol::AgentResult<talos_agent_api::AgentInterruptOutcome>,
    > {
        self.0.interrupt(params)
    }
    fn compact_session(
        &self,
        context: agent_protocol::AgentContext,
    ) -> agent_protocol::AgentFuture<
        '_,
        agent_protocol::AgentResult<agent_protocol::AgentRunExecution>,
    > {
        self.0.compact_session(context)
    }
    fn clear_session(
        &self,
        context: agent_protocol::AgentSessionContext,
        expected_history_cursor: talos_types::SessionHistoryCursor,
    ) -> agent_protocol::AgentFuture<'_, agent_protocol::AgentResult<()>> {
        self.0.clear_session(context, expected_history_cursor)
    }
    fn close_session(
        &self,
        context: agent_protocol::AgentSessionContext,
        expected_history_cursor: talos_types::SessionHistoryCursor,
    ) -> agent_protocol::AgentFuture<'_, agent_protocol::AgentResult<()>> {
        self.0.close_session(context, expected_history_cursor)
    }
    fn shutdown(
        &self,
        timeout: Duration,
    ) -> agent_protocol::AgentFuture<'_, agent_protocol::AgentResult<()>> {
        self.0.shutdown(timeout)
    }
    fn form_dream_memory(
        &self,
        params: agent_protocol::DreamMemoryParams,
    ) -> agent_protocol::AgentFuture<
        '_,
        agent_protocol::AgentResult<agent_protocol::DreamMemoryResult>,
    > {
        Box::pin(async move {
            assert!(params.after_cursor.is_none());
            Ok(dream_result())
        })
    }
}

struct Control(mpsc::Sender<Arc<AgentExecutionConnection>>);
#[tonic::async_trait]
impl pb::agent_node_control_server::AgentNodeControl for Control {
    type ConnectStream =
        Pin<Box<dyn tokio_stream::Stream<Item = Result<pb::ControlToNodeFrame, Status>> + Send>>;
    async fn connect(
        &self,
        request: Request<Streaming<pb::NodeToControlFrame>>,
    ) -> Result<Response<Self::ConnectStream>, Status> {
        let mut input = request.into_inner();
        let first = input.message().await?.unwrap();
        let Some(pb::node_to_control_frame::Body::Connect(first)) = first.body else {
            unreachable!()
        };
        let auth = agent_protocol::node_pb::decode_auth(first.auth).unwrap();
        let (connection, output) = AgentExecutionConnection::accept(auth, input);
        connection.ready().unwrap();
        self.0.send(connection).await.unwrap();
        Ok(Response::new(Box::pin(ReceiverStream::new(output).map(Ok))))
    }
    async fn register(
        &self,
        _: Request<pb::RegisterRequest>,
    ) -> Result<Response<pb::RegisterResponse>, Status> {
        unreachable!()
    }
    async fn renew_lease(
        &self,
        _: Request<pb::RenewLeaseRequest>,
    ) -> Result<Response<pb::RenewLeaseResponse>, Status> {
        unreachable!()
    }
    async fn heartbeat(
        &self,
        _: Request<pb::HeartbeatRequest>,
    ) -> Result<Response<pb::HeartbeatResponse>, Status> {
        unreachable!()
    }
    async fn unregister(
        &self,
        _: Request<pb::UnregisterRequest>,
    ) -> Result<Response<pb::UnregisterResponse>, Status> {
        unreachable!()
    }
}

struct Connected {
    client: RemoteAgentClient,
    connection: Arc<AgentExecutionConnection>,
    adapter: AgentHarnessRpcAdapter,
    stop: CancellationToken,
    worker: tokio::task::JoinHandle<agent_protocol::AgentResult<()>>,
    server: tokio::task::JoinHandle<()>,
}
impl Connected {
    async fn new(harness: Arc<Harness<FakeProvider>>) -> Self {
        let execution_store = harness.inner.execution_store.clone();
        Self::connect(vec![(TEST_AGENT_ID.into(), harness)], execution_store).await
    }
    async fn with_harnesses(
        harnesses: Vec<(String, Arc<dyn AgentHarness>)>,
        execution_store: Arc<talos_store::execution::WorkerExecutionStore>,
    ) -> Self {
        Self::connect(harnesses, execution_store).await
    }
    async fn connect(
        harnesses: Vec<(String, Arc<dyn AgentHarness>)>,
        execution_store: Arc<talos_store::execution::WorkerExecutionStore>,
    ) -> Self {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let certificate = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
        let pem = certificate.cert.pem().into_bytes();
        let identity = Identity::from_pem(&pem, certificate.signing_key.serialize_pem());
        let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = socket.local_addr().unwrap();
        drop(socket);
        let stop = CancellationToken::new();
        let server_stop = stop.clone();
        let (accepted, mut ready) = mpsc::channel(1);
        let server = tokio::spawn(async move {
            Server::builder()
                .tls_config(ServerTlsConfig::new().identity(identity))
                .unwrap()
                .add_service(pb::agent_node_control_server::AgentNodeControlServer::new(
                    Control(accepted),
                ))
                .serve_with_shutdown(address, server_stop.cancelled())
                .await
                .unwrap();
        });
        let home = tempfile::tempdir().unwrap();
        let harnesses = harnesses
            .into_iter()
            .map(|(id, harness)| {
                (
                    id,
                    Arc::new(crate::LocalExecutionHarness::new(
                        harness,
                        execution_store.clone(),
                    )) as Arc<dyn AgentHarness>,
                )
            })
            .collect();
        let adapter = AgentHarnessRpcAdapter::new(
            "node-1".into(),
            Arc::new(std::sync::RwLock::new(
                talos_config::Config::default()
                    .with_runtime_paths(talos_config::TalosPaths::from_home(home.path().to_owned()))
                    .with_workspace_definition(talos_config::WorkspaceDefinition::new(
                        "workspace-1",
                        "/tmp",
                    )),
            )),
            harnesses,
        );
        let worker_home = home;
        adapter
            .install_registration(
                Registration {
                    lease_token: "lease-secret".into(),
                    owner_user_id: "user-1".into(),
                    validity: LeaseValidity {
                        expires_at: 90,
                        server_at: 0,
                    },
                },
                Instant::now() + Duration::from_secs(90),
            )
            .unwrap();
        let auth = NodeAuth {
            node_id: "node-1".into(),
            token: "lease-secret".into(),
        };
        let node = AgentNodeClient::connect(
            &format!("https://{address}"),
            AgentTlsTrust::Certificate(pem.clone()),
        )
        .await
        .unwrap();
        let worker_adapter = adapter.clone();
        let worker_auth = auth.clone();
        let worker_stop = stop.child_token();
        let worker = tokio::spawn(async move {
            let _home = worker_home;
            node.run_execution_connection(worker_auth, worker_adapter, worker_stop)
                .await
        });
        let connection = tokio::time::timeout(Duration::from_secs(5), ready.recv())
            .await
            .unwrap()
            .unwrap();
        let client =
            RemoteAgentClient::from_connection(connection.clone(), TEST_AGENT_ID.into(), auth);
        Self {
            client,
            connection,
            adapter,
            stop,
            worker,
            server,
        }
    }
    async fn close(self) {
        self.connection.close();
        // Stop and drain the carrier before revoking its lease; buffered receipt
        // acknowledgements still belong to this live connection until it exits.
        self.stop.cancel();
        let result = self.worker.await.unwrap();
        self.adapter.clear_registration();
        assert!(
            result.is_ok()
                || result
                    .as_ref()
                    .err()
                    .is_some_and(|error| error.is_code(talos_error::ErrorCode::ServiceUnavailable)),
            "{result:?}"
        );
        self.adapter.drain_disconnected().await.unwrap();
        self.stop.cancel();
        self.server.await.unwrap();
    }
}

#[tokio::test]
async fn registered_worker_preserves_admission_input_settlement_and_management() {
    let (_journal_directory, journal) = crate::harness::test_support::execution_store().await;
    let provider = FakeProvider::new(FakeMode::Input);
    let fixture = Connected::new(Arc::new(Harness::new(
        TEST_AGENT_ID.into(),
        provider.clone(),
        journal.clone(),
    )))
    .await;
    let identity = talos_agent_api::AgentTurnRef::new("session-1", "outbound-input");
    let mut execution = fixture
        .client
        .start(run_params(identity.clone(), "message-1"))
        .await
        .unwrap();
    assert!(!provider.started.load(Ordering::Acquire));
    execution.admission.permit.consume().await.unwrap();
    provider.wait_started().await;
    let input = fixture
        .client
        .submit_input(AgentInputParams {
            command: None,
            agent_id: TEST_AGENT_ID.into(),
            identity: identity.clone(),
            input: user_message(&identity, "message-2"),
        })
        .await
        .unwrap();
    assert!(!provider.input_received.load(Ordering::Acquire));
    input.permit.consume().await.unwrap();
    while execution.events.recv().await.is_some() {}
    let history_cursor = super::rpc_tests::commit_received_settlement(
        &fixture.client,
        execution.settlement.recv().await.unwrap(),
    )
    .await;
    let mut compact_context = context(talos_agent_api::AgentTurnRef::new(
        "session-1",
        "outbound-compact",
    ));
    compact_context.history_cursor = Some(history_cursor);
    let compact = fixture
        .client
        .compact_session(compact_context)
        .await
        .unwrap();
    compact.admission.permit.consume().await.unwrap();
    let history_cursor = super::rpc_tests::commit_received_settlement(
        &fixture.client,
        compact.settlement.recv().await.unwrap(),
    )
    .await;
    // A host without Workspace memory preserves its domain failure across both unary RPCs.
    assert!(fixture
        .client
        .read_workspace_memory(session_params())
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::InvalidRequest));
    assert!(fixture
        .client
        .update_workspace_memory(
            session_params(),
            talos_memory::UserWorkspaceMemoryUpdate::RemoveEntry {
                key: "preference".into(),
            }
        )
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::InvalidRequest));
    fixture
        .client
        .clear_session(session_params(), history_cursor.clone())
        .await
        .unwrap();
    fixture
        .client
        .close_session(
            session_params(),
            fixture
                .client
                .read_session_execution_state(session_params())
                .await
                .unwrap()
                .unwrap()
                .history_cursor,
        )
        .await
        .unwrap();
    fixture
        .client
        .shutdown(Duration::from_secs(5))
        .await
        .unwrap();
    assert!(
        provider.clear_called.load(Ordering::Acquire)
            && provider.close_called.load(Ordering::Acquire)
            && provider.shutdown_called.load(Ordering::Acquire)
    );
    fixture.close().await;
}

#[tokio::test]
async fn outbound_cancel_before_commit_and_disconnect_after_commit_release_execution() {
    let (_journal_directory, journal) = crate::harness::test_support::execution_store().await;
    let provider = FakeProvider::new(FakeMode::Release);
    let fixture = Connected::new(Arc::new(Harness::new(
        TEST_AGENT_ID.into(),
        provider.clone(),
        journal.clone(),
    )))
    .await;
    let first = fixture
        .client
        .start(run_params(
            talos_agent_api::AgentTurnRef::new("session-1", "not-committed"),
            "message-1",
        ))
        .await
        .unwrap();
    drop(first);
    assert!(!provider.started.load(Ordering::Acquire));
    let identity = talos_agent_api::AgentTurnRef::new("session-2", "committed");
    let run = fixture
        .client
        .start(run_params(identity.clone(), "message-2"))
        .await
        .unwrap();
    run.admission.permit.consume().await.unwrap();
    provider.wait_started().await;
    fixture.connection.close();
    let error = run.settlement.recv().await.unwrap_err();
    assert!(error.is_code(talos_error::ErrorCode::ServiceUnavailable));
    // A network-disconnect scenario waits for the Worker carrier to observe EOF
    // before withdrawing the lease. Receipts buffered before EOF are still valid.
    tokio::time::timeout(Duration::from_secs(5), async {
        while !fixture.worker.is_finished() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    fixture.adapter.clear_registration();
    fixture.adapter.drain_disconnected().await.unwrap();
    let error = fixture
        .client
        .interrupt(AgentInterruptParams {
            agent_id: TEST_AGENT_ID.into(),
            identity,
        })
        .await
        .unwrap_err();
    assert!(error.is_code(talos_error::ErrorCode::ServiceUnavailable));
    fixture.close().await;
}

#[tokio::test]
async fn stalled_outbound_consumer_fails_only_its_call_while_other_calls_progress() {
    let (_journal_directory, journal) = crate::harness::test_support::execution_store().await;
    let provider = FakeProvider::new(FakeMode::FloodProgress);
    let independent = FakeProvider::new(FakeMode::Release);
    let fixture = Connected::with_harnesses(
        vec![
            (
                TEST_AGENT_ID.into(),
                Arc::new(Harness::new(
                    TEST_AGENT_ID.into(),
                    provider.clone(),
                    journal.clone(),
                )),
            ),
            (
                "agent-2".into(),
                Arc::new(DreamHarness(
                    Arc::new(Harness::new(
                        "agent-2".into(),
                        independent.clone(),
                        journal.clone(),
                    )),
                    None,
                )),
            ),
        ],
        journal.clone(),
    )
    .await;
    let independent_client = RemoteAgentClient::from_connection(
        fixture.connection.clone(),
        "agent-2".into(),
        NodeAuth {
            node_id: "node-1".into(),
            token: "lease-secret".into(),
        },
    );
    let mut blocked = fixture
        .client
        .start(run_params(
            talos_agent_api::AgentTurnRef::new("session-1", "blocked"),
            "message-1",
        ))
        .await
        .unwrap();
    blocked.admission.permit.consume().await.unwrap();
    provider.wait_started().await;
    // Keep progress unread while unrelated admission, interruption and Dream callbacks run.
    let other_calls = async {
        let compact = fixture
            .client
            .compact_session(context(talos_agent_api::AgentTurnRef::new(
                "session-2",
                "independent",
            )))
            .await
            .unwrap();
        compact.admission.permit.consume().await.unwrap();
        assert!(matches!(
            compact.settlement.recv().await.unwrap(),
            AgentRunSettlement::Finished { .. }
        ));
        let identity = talos_agent_api::AgentTurnRef::new("session-3", "interrupt-independent");
        let mut params = run_params(identity.clone(), "message-3");
        params.context.session.agent_id = "agent-2".into();
        let run = independent_client.start(params).await.unwrap();
        run.admission.permit.consume().await.unwrap();
        independent.wait_started().await;
        assert_eq!(
            independent_client
                .interrupt(AgentInterruptParams {
                    agent_id: "agent-2".into(),
                    identity
                })
                .await
                .unwrap(),
            talos_agent_api::AgentInterruptOutcome::Cancelled
        );
        assert!(matches!(
            run.settlement.recv().await.unwrap(),
            AgentRunSettlement::Finished { .. }
        ));
        let mut session = session_params();
        session.agent_id = "agent-2".into();
        session.session_id = "session-4".into();
        assert_eq!(
            independent_client
                .form_dream_memory(agent_protocol::DreamMemoryParams {
                    session: session.clone(),
                    after_cursor: None
                })
                .await
                .unwrap(),
            dream_result()
        );
        let result = independent_client
            .generate_session_title(agent_protocol::AgentSessionTitleParams {
                mode: agent_protocol::AgentSessionTitleMode::Generate,
                identity: talos_agent_api::AgentTurnRef::new(&session.session_id, "title-turn"),
                session,
            })
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            result.model_usage,
            Some(dream_result().formation.unwrap().model_usage)
        );
        assert_eq!(
            result.outcome,
            agent_protocol::AgentSessionTitleOutcome::Generated {
                title: "Worker title".into()
            }
        );
    };
    let (failed, ()) = tokio::time::timeout(Duration::from_secs(8), async {
        tokio::join!(blocked.settlement.recv(), other_calls)
    })
    .await
    .unwrap();
    assert!(failed
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ServiceUnavailable));
    while blocked.events.recv().await.is_some() {}
    // Transport loss alone cannot confirm the missing business terminal fact.
    assert!(fixture
        .client
        .clear_session(session_params(), Default::default())
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ActiveTurnRunning));
    assert!(
        !fixture
            .client
            .read_session_execution_state(session_params())
            .await
            .unwrap()
            .unwrap()
            .handoff_ready
    );
    fixture.close().await;
}

#[tokio::test]
async fn registered_worker_admits_next_turn_while_title_is_pending() {
    let (_journal_directory, journal) = crate::harness::test_support::execution_store().await;
    let pause = Arc::new(TitlePause {
        started: Semaphore::new(0),
        finish: Semaphore::new(0),
    });
    let harness = Harness::new(
        TEST_AGENT_ID.into(),
        FakeProvider::new(FakeMode::BurstProgress),
        journal.clone(),
    );
    let fixture = Connected::with_harnesses(
        vec![(
            TEST_AGENT_ID.into(),
            Arc::new(DreamHarness(Arc::new(harness), Some(pause.clone()))),
        )],
        journal,
    )
    .await;
    let session = session_params();
    let title = fixture
        .client
        .generate_session_title(agent_protocol::AgentSessionTitleParams {
            identity: talos_agent_api::AgentTurnRef::new(&session.session_id, "completed"),
            session: session.clone(),
            mode: agent_protocol::AgentSessionTitleMode::Generate,
        });
    let turn = async {
        pause.started.acquire().await.unwrap().forget();
        let run = fixture
            .client
            .start(run_params(
                talos_agent_api::AgentTurnRef::new(&session.session_id, "next"),
                "message-next",
            ))
            .await;
        pause.finish.add_permits(1);
        run
    };
    let (title, turn) =
        tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(title, turn) })
            .await
            .unwrap();
    drop(turn.unwrap());
    assert_eq!(
        title.unwrap().unwrap().outcome,
        agent_protocol::AgentSessionTitleOutcome::Generated {
            title: "Worker title".into()
        }
    );
    fixture.close().await;
}

#[tokio::test]
async fn registered_worker_backpressures_a_consuming_progress_stream() {
    let (_journal_directory, journal) = crate::harness::test_support::execution_store().await;
    let provider = FakeProvider::new(FakeMode::BurstProgress);
    let fixture = Connected::new(Arc::new(Harness::new(
        TEST_AGENT_ID.into(),
        provider,
        journal.clone(),
    )))
    .await;
    let mut run = fixture
        .client
        .start(run_params(
            talos_agent_api::AgentTurnRef::new("session-burst", "burst"),
            "message-burst",
        ))
        .await
        .unwrap();
    run.admission.permit.consume().await.unwrap();
    let mut events = Vec::new();
    while let Some(event) = run.events.recv().await {
        events.push(event);
        // An ordinary journaling consumer is slower than a buffered token burst.
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(events.len(), 128);
    assert!(matches!(
        run.settlement.recv().await.unwrap(),
        AgentRunSettlement::Finished { .. }
    ));
    fixture
        .client
        .clear_session(session_params(), Default::default())
        .await
        .unwrap();
    fixture.close().await;
}

fn dream_result() -> agent_protocol::DreamMemoryResult {
    agent_protocol::DreamMemoryResult {
        processed_until_seq: 17,
        formation: Some(agent_protocol::DreamMemoryFormation {
            covers_until_seq: Some(17),
            model_usage: agent_protocol::AgentMemoryModelUsage {
                request_id: "worker-dream-call".into(),
                model_ref: talos_types::ModelRef {
                    provider: "worker-provider".into(),
                    id: "worker-model".into(),
                },
                usage: talos_types::TokenUsage {
                    input_tokens: 2,
                    output_tokens: 1,
                    total_tokens: 3,
                    ..Default::default()
                },
                completed_at: 100,
                timezone: "Asia/Shanghai".into(),
            },
            failure: None,
        }),
        next_cursor: agent_protocol::DreamMemoryCursor {
            generation: 0,
            offset: 7,
        },
    }
}

#[tokio::test]
async fn registered_worker_preserves_idle_activity_and_targeted_cancellation_boundaries() {
    use talos_agent_api::{
        AgentActivityTarget, AgentBackgroundWork, AgentForegroundState, AgentSessionActivity,
        AgentSessionChild, AgentSessionTerminal, AgentSessionTool, AgentSessionToolStatus,
        AgentTerminalSize,
    };
    let (_directory, journal) = crate::harness::test_support::execution_store().await;
    let provider = FakeProvider::new(FakeMode::Release);
    let fixture = Connected::new(Arc::new(Harness::new(
        TEST_AGENT_ID.into(),
        provider.clone(),
        journal.clone(),
    )))
    .await;
    assert_eq!(
        fixture
            .client
            .read_session_activity(session_params())
            .await
            .unwrap(),
        None
    );
    let mut execution = fixture
        .client
        .start(run_params(
            talos_agent_api::AgentTurnRef::new("session-1", "foreground"),
            "message-1",
        ))
        .await
        .unwrap();
    execution.admission.permit.consume().await.unwrap();
    provider.wait_started().await;
    provider.release.notify_waiters();
    while execution.events.recv().await.is_some() {}
    assert!(matches!(
        execution.settlement.recv().await.unwrap(),
        AgentRunSettlement::Finished { .. }
    ));
    let mut scope = session_params();
    scope.workspace.root = "/tmp/user-1".into();
    let committed = journal
        .append_activity(
            &scope,
            0,
            AgentSessionActivity {
                messages_truncated: false,
                messages: Vec::new(),
                connection: talos_agent_api::AgentSessionConnectionState::Connected,
                presentation: Default::default(),
                pending_actions: vec![talos_types::PendingUserAction {
                    external_scope: None,
                    action_id: "approval".into(),
                    call_id: "child-tool".into(),
                    item_id: None,
                    state: talos_types::UserActionState::Pending,
                    params: talos_types::UserActionParams::ExternalPermission(
                        talos_types::ExternalPermissionParams {
                            scope: talos_types::ExternalInteractionScope::Session {
                                session_id: "child".into(),
                                tool_call_id: Some("child-tool".into()),
                            },
                            title: "Approve child command".into(),
                            description: None,
                            subject: Some(Box::new(
                                talos_types::ExternalPermissionSubject::ToolCall {
                                    call_id: "child-tool".into(),
                                    title: Some("Child tool".into()),
                                },
                            )),
                            options: vec![talos_types::ExternalPermissionOption {
                                id: "allow".into(),
                                label: "Allow once".into(),
                                kind: talos_types::ExternalPermissionOptionKind::AllowOnce,
                            }],
                        },
                    ),
                }],
                foreground: AgentForegroundState::Idle,
                background: Some(vec![
                    AgentBackgroundWork::Terminal {
                        terminal_id: "terminal".into(),
                    },
                    AgentBackgroundWork::ToolCall {
                        tool_call_id: "watcher".into(),
                    },
                    AgentBackgroundWork::Child {
                        session_id: "child".into(),
                    },
                ]),
                tools: vec![AgentSessionTool {
                    references: Vec::new(),
                    locations: Vec::new(),
                    tool_call_id: "watcher".into(),
                    title: Some("Watcher".into()),
                    status: AgentSessionToolStatus::Paused,
                    cancellable: true,
                    arguments: Some(talos_types::ToolArguments::new(
                        serde_json::json!({ "path": "code.rs" }),
                    )),
                    result: Some(talos_agent_api::AgentToolResult {
                        metrics: None,
                        call_id: "watcher".into(),
                        tool_name: "Watcher".into(),
                        content: vec![talos_types::TalosContentItem::Text {
                            text: "Background output".into(),
                        }],
                        is_error: false,
                    }),
                }],
                terminals: vec![AgentSessionTerminal {
                    terminal_id: "terminal".into(),
                    command: Some("watch".into()),
                    cwd: Some("/tmp/user-1".into()),
                    output: vec![0xf0, 0x9f, 0xff, 0, 0x1b],
                    output_truncated: true,
                    exit_status: None,
                    size: Some(AgentTerminalSize {
                        columns: 120,
                        rows: 40,
                    }),
                    cancellable: true,
                }],
                children: vec![AgentSessionChild {
                    messages_truncated: false,
                    presentation: Default::default(),
                    parent_session_id: None,
                    messages: Vec::new(),
                    tools: Vec::new(),
                    terminals: Vec::new(),
                    background: None,
                    session_id: "child".into(),
                    title: Some("Research".into()),
                    foreground: AgentForegroundState::Running,
                    background_running: Some(false),
                    cancellable: true,
                }],
            },
            100,
        )
        .await
        .unwrap();
    assert_eq!(
        fixture
            .client
            .read_session_activity(session_params())
            .await
            .unwrap(),
        Some(committed)
    );
    assert_eq!(
        fixture
            .client
            .read_session_execution_state(session_params())
            .await
            .unwrap()
            .unwrap()
            .active_turn,
        None
    );
    let target = AgentActivityTarget::Terminal {
        scope: talos_agent_api::AgentActivityScope::Root,
        terminal_id: "terminal".into(),
    };
    assert!(fixture
        .client
        .cancel_session_activity(session_params(), 1, target.clone())
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::EventCursorExpired));
    // The valid target reaches this Fake Provider's explicit unsupported result.
    assert!(fixture
        .client
        .cancel_session_activity(session_params(), 0, target)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::InvalidRequest));
    assert!(fixture
        .client
        .cancel_session_activity(
            session_params(),
            0,
            AgentActivityTarget::ToolCall {
                scope: talos_agent_api::AgentActivityScope::Root,
                tool_call_id: "missing".into()
            }
        )
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ResourceNotFound));
    assert!(fixture
        .client
        .respond_session_activity(
            session_params(),
            1,
            "approval".into(),
            talos_types::UserActionResponse::ExternalPermission(
                talos_types::ExternalPermissionResponse::Cancelled
            ),
        )
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::EventCursorExpired));
    assert!(fixture
        .client
        .respond_session_activity(
            session_params(),
            0,
            "missing".into(),
            talos_types::UserActionResponse::ExternalPermission(
                talos_types::ExternalPermissionResponse::Cancelled
            ),
        )
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ResourceNotFound));
    // This Fake Provider reports unsupported only after validating the exact action.
    assert!(fixture
        .client
        .respond_session_activity(
            session_params(),
            0,
            "approval".into(),
            talos_types::UserActionResponse::ExternalPermission(
                talos_types::ExternalPermissionResponse::SelectedOption {
                    option_id: "allow".into()
                }
            ),
        )
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::InvalidRequest));
    let mut other_user = session_params();
    other_user.workspace.user_id = "other-user".into();
    assert!(fixture
        .client
        .read_session_activity(other_user)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::PermissionDenied));
    fixture.close().await;
}

#[tokio::test]
async fn another_valid_coordinator_can_read_but_cannot_cancel_idle_session_activity() {
    let (_directory, journal) = crate::harness::test_support::execution_store().await;
    let provider = FakeProvider::new(FakeMode::Release);
    let fixture = Connected::new(Arc::new(Harness::new(
        TEST_AGENT_ID.into(),
        provider.clone(),
        journal,
    )))
    .await;
    let mut execution = fixture
        .client
        .start(run_params(
            talos_agent_api::AgentTurnRef::new("session-1", "owned-foreground"),
            "message-1",
        ))
        .await
        .unwrap();
    execution.admission.permit.consume().await.unwrap();
    provider.wait_started().await;
    provider.release.notify_waiters();
    while execution.events.recv().await.is_some() {}
    assert!(matches!(
        execution.settlement.recv().await.unwrap(),
        AgentRunSettlement::Finished { .. }
    ));
    let other = fixture
        .client
        .clone()
        .with_coordinator_id(uuid::Uuid::new_v4().to_string())
        .unwrap();
    assert_eq!(
        other.read_session_activity(session_params()).await.unwrap(),
        None
    );
    assert!(other
        .cancel_session_activity(
            session_params(),
            0,
            talos_agent_api::AgentActivityTarget::Terminal {
                scope: talos_agent_api::AgentActivityScope::Root,
                terminal_id: "terminal".into(),
            }
        )
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::Conflict));
    assert!(other
        .respond_session_activity(
            session_params(),
            0,
            "approval".into(),
            talos_types::UserActionResponse::ExternalPermission(
                talos_types::ExternalPermissionResponse::Cancelled
            ),
        )
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::Conflict));
    fixture.close().await;
}

#[path = "rpc_connect_tests/native_session_tests.rs"]
mod native_session;
