use super::*;
use agent_protocol::{
    AgentAdmission, AgentAdmissionPermit, AgentContext, AgentFuture, AgentInputParams,
    AgentProgressEventReceiver, AgentRunParams, AgentRunSettlementReceiver, AgentSessionContext,
};
use talos_agent_api::{
    AgentEvent, AgentEventPayload, AgentInterruptOutcome, AgentRunMetrics, AgentTurnRef,
};
use tokio::sync::oneshot;

struct RunningHarness(
    CancellationToken,
    mpsc::Sender<AgentEvent>,
    TalosResult<AgentInterruptOutcome>,
);

impl AgentHarness for RunningHarness {
    fn start(&self, _: AgentRunParams) -> AgentFuture<'_, TalosResult<AgentRunExecution>> {
        unreachable!()
    }
    fn submit_input(&self, _: AgentInputParams) -> AgentFuture<'_, TalosResult<AgentAdmission>> {
        unreachable!()
    }
    fn compact_session(&self, _: AgentContext) -> AgentFuture<'_, TalosResult<AgentRunExecution>> {
        unreachable!()
    }
    fn clear_session(
        &self,
        _: AgentSessionContext,
        _expected_history_cursor: talos_types::SessionHistoryCursor,
    ) -> AgentFuture<'_, TalosResult<()>> {
        unreachable!()
    }
    fn close_session(
        &self,
        _: AgentSessionContext,
        _expected_history_cursor: talos_types::SessionHistoryCursor,
    ) -> AgentFuture<'_, TalosResult<()>> {
        unreachable!()
    }
    fn shutdown(&self, _: Duration) -> AgentFuture<'_, TalosResult<()>> {
        unreachable!()
    }
    fn interrupt(
        &self,
        _: AgentInterruptParams,
    ) -> AgentFuture<'_, TalosResult<AgentInterruptOutcome>> {
        Box::pin(async {
            // The real Provider can be blocked in an event send. Its consumer
            // must be closed before interruption waits for cooperative cleanup.
            self.1.closed().await;
            self.0.cancel();
            self.2.clone()
        })
    }
}

struct GuardedRun {
    _home: tempfile::TempDir,
    adapter: AgentHarnessRpcAdapter,
    lease: Lease,
    identity: AgentTurnRef,
    peer: String,
    stopped: CancellationToken,
    events: mpsc::Sender<AgentEvent>,
    settle: oneshot::Sender<TalosResult<agent_protocol::AgentRunSettlement>>,
    response: Response<RpcStream<pb::RunResponse>>,
}

async fn guarded_run(interrupt: TalosResult<AgentInterruptOutcome>) -> GuardedRun {
    let stopped = CancellationToken::new();
    let (events, receiver) = mpsc::channel(1);
    let harness: Arc<dyn AgentHarness> =
        Arc::new(RunningHarness(stopped.clone(), events.clone(), interrupt));
    let home = tempfile::tempdir().unwrap();
    let adapter = AgentHarnessRpcAdapter::new(WorkerExecution::new(
        "node".into(),
        Arc::new(std::sync::RwLock::new(
            Config::default()
                .with_runtime_paths(talos_config::TalosPaths::from_home(home.path().to_owned())),
        )),
        vec![("agent".into(), harness.clone())],
    ));
    adapter
        .install_registration(
            Registration {
                lease_token: "token".into(),
                owner_user_id: "owner".into(),
                validity: agent_protocol::LeaseValidity {
                    server_at: 0,
                    expires_at: 90,
                },
            },
            Instant::now() + Duration::from_secs(90),
        )
        .unwrap();
    let lease = adapter
        .execution
        .authorize(&NodeAuth {
            node_id: "node".into(),
            token: "token".into(),
        })
        .unwrap();
    let (settle, settlement) = oneshot::channel();
    let identity = AgentTurnRef::new("session", "turn");
    let peer = uuid::Uuid::new_v4().to_string();
    let (accepted, did_accept) = oneshot::channel();
    let session = AgentSessionContext {
        definition: None,
        agent_id: "agent".into(),
        session_id: identity.session_id.clone(),
        workspace: adapter
            .execution
            .config
            .read()
            .unwrap()
            .resolve_workspace("default", "owner")
            .unwrap(),
    };
    let caller = talos_types::AgentCaller {
        agent_id: session.agent_id.clone(),
        session_id: identity.session_id.clone(),
        turn_id: identity.turn_id.clone(),
    };
    let pin = adapter
        .execution
        .session_owner
        .pin(&identity.session_id)
        .unwrap();
    let reservation = adapter
        .execution
        .session_gate
        .reserve(
            &session,
            &identity,
            &peer,
            &Default::default(),
            session_gate::RunAdmission::NewTurn,
        )
        .unwrap();
    let execution = adapter.execution.guard_run(
        lease.clone(),
        harness,
        AgentRunExecution {
            admission: AgentAdmission {
                events: vec![],
                permit: AgentAdmissionPermit::new(async move {
                    accepted.send(()).unwrap();
                    Ok(())
                }),
            },
            events: AgentProgressEventReceiver::new(receiver),
            settlement: AgentRunSettlementReceiver::new(settlement),
        },
        session,
        caller,
        (
            pin,
            Box::new(()),
            reservation,
            NodeAuth {
                node_id: lease.node_id.clone(),
                token: String::new(),
            },
        ),
    );
    let response = adapter.serve_run(Box::pin(async { Ok(()) }), lease.clone(), Ok(execution));
    did_accept.await.unwrap();
    GuardedRun {
        _home: home,
        adapter,
        lease,
        identity,
        peer,
        stopped,
        events,
        settle,
        response,
    }
}

#[tokio::test]
async fn unread_progress_stream_still_interrupts_on_revocation_and_expiry() {
    for revoke in [true, false] {
        let run = guarded_run(Ok(AgentInterruptOutcome::Cancelled)).await;
        // Keep the response alive without reading until a progress send is
        // actually pending, so lease revocation is tested against backpressure
        // rather than a still-draining queue.
        let mut sequence = 0;
        let _blocked = loop {
            sequence += 1;
            assert!(
                sequence <= 64,
                "progress should block within the existing RPC frame queue"
            );
            let mut send = Box::pin(run.events.send(AgentEvent {
                identity: run.identity.clone(),
                sequence,
                occurred_at: 0,
                payload: AgentEventPayload::MetricsUpdated(AgentRunMetrics::default()),
            }));
            match tokio::time::timeout(Duration::from_millis(200), send.as_mut()).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) => panic!("progress send failed before the lease ended"),
                Err(_) => break send,
            }
        };
        assert_eq!(run.events.capacity(), 0);
        assert!(!run.stopped.is_cancelled());
        if revoke {
            run.adapter.execution.clear_registration();
        } else {
            run.lease.deadline.send_replace(Instant::now());
        }
        tokio::time::timeout(Duration::from_secs(2), run.stopped.cancelled())
            .await
            .expect("lease must interrupt even while nobody reads");
        tokio::time::timeout(Duration::from_secs(2), run.events.closed())
            .await
            .unwrap();
        assert!(run
            .adapter
            .execution
            .session_owner
            .holds_turn(&run.identity));
        run.settle
            .send(Ok(finished_receipt(&run.identity)))
            .unwrap();
        run.adapter.drain_disconnected().await.unwrap();
        assert!(!run
            .adapter
            .execution
            .session_owner
            .holds_turn(&run.identity));
        assert!(run.adapter.execution.active.lock().unwrap().is_empty());
        // Cancellation never fabricates a successful settlement.
        let mut stream = run.response.into_inner();
        use tokio_stream::StreamExt;
        while let Some(frame) = stream.next().await {
            assert!(!matches!(
                frame.unwrap().result,
                Some(pb::run_response::Result::Settlement(_))
            ));
        }
    }
}

#[tokio::test]
async fn disconnected_execution_continues_until_authorization_revocation() {
    assert_disconnected_cleanup(false).await;
    assert_disconnected_cleanup(true).await;
}

async fn assert_disconnected_cleanup(finished: bool) {
    let interrupt = if finished {
        Err(TalosError::new(
            ErrorCode::ResourceNotFound,
            "finished Harness Turn was removed",
        ))
    } else {
        Ok(AgentInterruptOutcome::CleanupUnconfirmed { task_count: 1 })
    };
    let run = guarded_run(interrupt).await;
    if finished {
        run.settle
            .send(Ok(finished_receipt(&run.identity)))
            .unwrap();
    }
    drop(run.response);
    tokio::task::yield_now().await;
    assert!(!run.stopped.is_cancelled());
    run.adapter.execution.clear_registration();
    let cleanup = tokio::time::timeout(Duration::from_secs(2), run.adapter.drain_disconnected())
        .await
        .unwrap();
    assert!(run.stopped.is_cancelled());
    assert_eq!(
        run.adapter
            .execution
            .session_owner
            .holds_turn(&run.identity),
        !finished
    );
    if finished {
        cleanup.unwrap();
        assert!(run
            .adapter
            .execution
            .session_gate
            .authorize_active("agent", &run.identity, &run.peer)
            .unwrap());
    } else {
        assert!(cleanup
            .unwrap_err()
            .is_code(ErrorCode::RunCleanupUnconfirmed));
        assert!(!run
            .adapter
            .execution
            .session_gate
            .authorize_active("agent", &run.identity, &run.peer)
            .unwrap());
    }
}

fn finished_receipt(identity: &AgentTurnRef) -> agent_protocol::AgentRunSettlement {
    agent_protocol::AgentRunSettlement::Finished {
        event: AgentEvent {
            identity: identity.clone(),
            sequence: 2,
            occurred_at: 1,
            payload: AgentEventPayload::TurnCompleted(talos_agent_api::AgentTurnCompleted {
                stop_reason: talos_agent_api::AgentStopReason::EndTurn,
            }),
        },
        metrics: AgentRunMetrics::default(),
        result: Ok(()),
    }
}
