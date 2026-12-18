//! Deterministic carrier regression; real Provider acceptance lives in group 18.
use super::*;
use agent_client::{AgentExecutionConnection, AgentNodeClient};
use agent_pb as pb;
use agent_protocol::{AgentInputParams, AgentInterruptParams};
use std::pin::Pin;
use tokio::sync::{mpsc, Semaphore};
use tokio_stream::{wrappers::ReceiverStream, StreamExt};
use tonic::{Request, Response, Status, Streaming};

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
    ) -> agent_protocol::AgentFuture<'_, agent_protocol::AgentResult<AgentInterruptOutcome>> {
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
        let (connection, output) =
            AgentExecutionConnection::accept(auth, first.capabilities, input);
        connection.ready().unwrap();
        self.0.send(connection).await.unwrap();
        Ok(Response::new(Box::pin(ReceiverStream::new(output).map(Ok))))
    }
    async fn publish_agent_definitions(
        &self,
        _: Request<pb::PublishAgentDefinitionsRequest>,
    ) -> Result<Response<pb::PublishAgentDefinitionsResponse>, Status> {
        Err(Status::unimplemented("definition publication is unused"))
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
    worker: tokio::task::JoinHandle<agent_protocol::AgentResult<()>>,
    server: TlsServer,
}
impl Connected {
    async fn new(provider: FakeProvider) -> Self {
        let home = tempfile::tempdir().unwrap();
        let harness = create_agent_harness(
            TEST_AGENT_ID.into(),
            provider,
            open_journal(home.path()).await,
            Default::default(),
        );
        Self::connect(home, vec![(TEST_AGENT_ID.into(), harness)]).await
    }

    async fn connect(
        home: tempfile::TempDir,
        harnesses: Vec<(String, Arc<dyn AgentHarness>)>,
    ) -> Self {
        let config = config(home.path());
        let environment = Arc::new(crate::manager::Manager::new(config.clone(), None));
        let adapter = AgentHarnessRpcAdapter::new(
            crate::ingress::WorkerExecution::new(auth().node_id, config, harnesses)
                .with_environment(environment),
        );
        register(&adapter, 90);
        let (accepted, mut ready) = mpsc::channel(1);
        let server = TlsServer::start(home, |builder| {
            builder.add_service(pb::agent_node_control_server::AgentNodeControlServer::new(
                Control(accepted),
            ))
        })
        .await;
        let node = AgentNodeClient::connect(&server.endpoint, server.trust())
            .await
            .unwrap();
        let worker_adapter = adapter.clone();
        let worker_stop = server.stop.child_token();
        let worker = tokio::spawn(async move {
            crate::run_execution_connection(&node, auth(), worker_adapter, worker_stop, None).await
        });
        let connection = tokio::time::timeout(Duration::from_secs(5), ready.recv())
            .await
            .unwrap()
            .unwrap();
        let client =
            RemoteAgentClient::from_connection(connection.clone(), TEST_AGENT_ID.into(), auth());
        Self {
            client,
            connection,
            adapter,
            worker,
            server,
        }
    }
    async fn close(self) {
        self.connection.close();
        // Stop and drain the carrier before revoking its lease; buffered receipt
        // acknowledgements still belong to this live connection until it exits.
        self.server.stop.cancel();
        let result = self.worker.await.unwrap();
        self.adapter.clear_registration();
        assert!(
            result.is_ok()
                || result
                    .as_ref()
                    .err()
                    .is_some_and(|error| error.is_code(ErrorCode::ServiceUnavailable)),
            "{result:?}"
        );
        self.adapter.drain_disconnected().await.unwrap();
        self.server.task.await.unwrap();
    }
}

#[tokio::test]
async fn registered_worker_preserves_admission_input_settlement_and_management() {
    let provider = FakeProvider::new(FakeMode::Input);
    let fixture = Connected::new(provider.clone()).await;
    let identity = AgentTurnRef::new("session-1", "outbound-input");
    let (mut events, settlement) = start_live(
        &fixture.client,
        &provider,
        run_params(identity.clone(), "message-1"),
    )
    .await;
    deliver_input(
        &fixture.client,
        &provider,
        input_params(&identity, "message-2"),
    )
    .await;
    while events.recv().await.is_some() {}
    let history_cursor = compact_after_turn(&fixture.client, settlement, "outbound-compact").await;
    // A host without Workspace memory preserves its domain failure across both unary RPCs.
    assert!(fixture
        .client
        .read_workspace_memory(session_params())
        .await
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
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
        .is_code(ErrorCode::InvalidRequest));
    clear_close_and_shutdown(&fixture.client, &provider, history_cursor).await;
    fixture.close().await;
}

#[tokio::test]
async fn outbound_cancel_before_commit_and_disconnect_after_commit_release_execution() {
    let provider = FakeProvider::new(FakeMode::Release);
    let fixture = Connected::new(provider.clone()).await;
    let first = fixture
        .client
        .start(run_params(
            AgentTurnRef::new("session-1", "not-committed"),
            "message-1",
        ))
        .await
        .unwrap();
    drop(first);
    assert!(!provider.started.load(Ordering::Acquire));
    let identity = AgentTurnRef::new("session-2", "committed");
    let (_events, settlement) = start_live(
        &fixture.client,
        &provider,
        run_params(identity.clone(), "message-2"),
    )
    .await;
    fixture.connection.close();
    let error = settlement.recv().await.unwrap_err();
    assert!(error.is_code(ErrorCode::ServiceUnavailable));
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
        .interrupt(interrupt_params(identity))
        .await
        .unwrap_err();
    assert!(error.is_code(ErrorCode::ServiceUnavailable));
    fixture.close().await;
}

#[tokio::test]
async fn stalled_outbound_consumer_fails_only_its_call_while_other_calls_progress() {
    let home = tempfile::tempdir().unwrap();
    let journal = open_journal(home.path()).await;
    let provider = FakeProvider::new(FakeMode::FloodProgress);
    let independent = FakeProvider::new(FakeMode::Release);
    let primary = create_agent_harness(
        TEST_AGENT_ID.into(),
        provider.clone(),
        journal.clone(),
        Default::default(),
    );
    let other = create_agent_harness(
        "agent-2".into(),
        independent.clone(),
        journal,
        Default::default(),
    );
    let fixture = Connected::connect(
        home,
        vec![
            (TEST_AGENT_ID.into(), primary),
            ("agent-2".into(), Arc::new(DreamHarness(other, None))),
        ],
    )
    .await;
    let independent_client =
        RemoteAgentClient::from_connection(fixture.connection.clone(), "agent-2".into(), auth());
    let mut blocked = fixture
        .client
        .start(run_params(
            AgentTurnRef::new("session-1", "blocked"),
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
            .compact_session(context(AgentTurnRef::new("session-2", "independent")))
            .await
            .unwrap();
        compact.admission.permit.consume().await.unwrap();
        assert!(matches!(
            compact.settlement.recv().await.unwrap(),
            AgentRunSettlement::Finished { .. }
        ));
        let identity = AgentTurnRef::new("session-3", "interrupt-independent");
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
            AgentInterruptOutcome::Cancelled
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
                identity: AgentTurnRef::new(&session.session_id, "title-turn"),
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
    assert!(failed.unwrap_err().is_code(ErrorCode::ServiceUnavailable));
    while blocked.events.recv().await.is_some() {}
    // Transport loss alone cannot confirm the missing business terminal fact.
    assert!(fixture
        .client
        .clear_session(session_params(), Default::default())
        .await
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    assert!(!execution_state(&fixture.client).await.handoff_ready);
    fixture.close().await;
}

#[tokio::test]
async fn registered_worker_admits_next_turn_while_title_is_pending() {
    let home = tempfile::tempdir().unwrap();
    let pause = Arc::new(TitlePause {
        started: Semaphore::new(0),
        finish: Semaphore::new(0),
    });
    let harness = create_agent_harness(
        TEST_AGENT_ID.into(),
        FakeProvider::new(FakeMode::BurstProgress),
        open_journal(home.path()).await,
        Default::default(),
    );
    let fixture = Connected::connect(
        home,
        vec![(
            TEST_AGENT_ID.into(),
            Arc::new(DreamHarness(harness, Some(pause.clone()))),
        )],
    )
    .await;
    let session = session_params();
    let title = fixture
        .client
        .generate_session_title(agent_protocol::AgentSessionTitleParams {
            identity: AgentTurnRef::new(&session.session_id, "completed"),
            session: session.clone(),
            mode: agent_protocol::AgentSessionTitleMode::Generate,
        });
    let turn = async {
        pause.started.acquire().await.unwrap().forget();
        let run = fixture
            .client
            .start(run_params(
                AgentTurnRef::new(&session.session_id, "next"),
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
    let fixture = Connected::new(FakeProvider::new(FakeMode::BurstProgress)).await;
    let mut run = fixture
        .client
        .start(run_params(
            AgentTurnRef::new("session-burst", "burst"),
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
async fn registered_worker_swarm_route_requires_workspace_and_mounted_runtime() {
    use agent_protocol::{WorkerEnvironment, WorkerEnvironmentContext};
    let fixture = Connected::connect(tempfile::tempdir().unwrap(), Vec::new()).await;
    let env =
        agent_client::AgentEnvironmentClient::from_connection(fixture.connection.clone(), auth());
    let request = talos_types::SwarmListRequest {
        coordinator_session_id: "session-1".into(),
    };
    let mut context = WorkerEnvironmentContext {
        user_id: "user-1".into(),
        username: None,
        workspace_id: None,
    };
    let rejected = env
        .list_swarms(context.clone(), request.clone())
        .await
        .unwrap_err();
    assert!(rejected.is_code(ErrorCode::PermissionDenied));
    context.workspace_id = Some("default".into());
    let unavailable = env.list_swarms(context, request).await.unwrap_err();
    assert!(unavailable.is_code(ErrorCode::ServiceUnavailable));
    fixture.close().await;
}
