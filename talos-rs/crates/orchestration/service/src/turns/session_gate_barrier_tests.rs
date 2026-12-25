use super::*;

fn set_pending_question(
    execution: &RecordingAgentExecution,
    action_id: &str,
    call_id: &str,
    question: &str,
) {
    *execution.pending_waiting_input.lock().unwrap() =
        Some(talos_agent_api::AgentPendingInput::UserAction {
            action: talos_types::PendingUserAction {
                action_id: action_id.into(),
                call_id: call_id.into(),
                item_id: None,
                state: talos_types::UserActionState::Pending,
                params: talos_types::UserActionParams::Question(talos_types::QuestionParams {
                    header: "Question".into(),
                    question: question.into(),
                    options: Vec::new(),
                }),
            },
        });
}

async fn start_waiting_turn(
    h: &ContentionHarness,
    action_id: &str,
    call_id: &str,
    question: &str,
    reqs: usize,
) -> String {
    set_pending_question(&h.execution, action_id, call_id, question);
    let turn = h.start(question).await;
    wait_for_stream_requests(&h.execution, reqs).await;
    let turn_ref = AgentTurnRef::new("s1", &turn.turn_id);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if h.journal.active_turn_state("s1").await.unwrap()
                == Some((
                    turn_ref.clone(),
                    talos_agent_api::ActiveTurnState::WaitingForInput,
                ))
                && h.service
                    .turns()
                    .delivery
                    .terminal_commit_waiter(&turn_ref)
                    .is_none()
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("turn must reach WaitingForInput");
    wait_gate_idle(&h.service, "s1").await;
    turn.turn_id
}

#[tokio::test]
async fn failed_and_dropped_admission_permit_immediately_allow_next_start_retry_and_compact() {
    use crate::test_support::runtime::AdmissionFault;
    use talos_agent::AgentHarness;

    let h = build_contention_harness(None).await;

    // 1. Failed admission permit allows immediate start_turn.
    *h.execution.admission_fault.lock().unwrap() = AdmissionFault::BeforeCommit;
    h.start_err("fails at permit", ErrorCode::ServiceUnavailable)
        .await;
    let started = h.start("immediate next start").await;
    wait_for_stream_requests(&h.execution, 1).await;
    h.wait_settled(&started.turn_id).await;

    // 2. Failed turn + failed retry permit allows immediate retry.
    *h.execution.turn_errors_remaining.lock().unwrap() = 1;
    let failed = h.start("turn to fail").await;
    wait_for_stream_requests(&h.execution, 2).await;
    h.wait_settled(&failed.turn_id).await;

    let session = h
        .service
        .sessions()
        .load_record("s1")
        .await
        .unwrap()
        .unwrap();
    *h.execution.admission_fault.lock().unwrap() = AdmissionFault::BeforeCommit;
    let retry = |mid: &str, text: &str| crate::turns::TurnRetryParams {
        input: test_user_input(text),
        client_message_id: mid.into(),
        retry_of_message_id: failed.message_id.clone().unwrap(),
    };
    assert!(h
        .service
        .turns()
        .submit_retry(&h.actor, session.clone(), retry("r1", "fail"))
        .await
        .unwrap_err()
        .is_code(ErrorCode::ServiceUnavailable));
    let retried = h
        .service
        .turns()
        .submit_retry(&h.actor, session, retry("r2", "ok"))
        .await
        .unwrap();
    wait_for_stream_requests(&h.execution, 3).await;
    h.wait_settled(&retried.turn_id).await;

    // 3. Failed admission permit followed immediately by compact_session succeeds.
    *h.execution.admission_fault.lock().unwrap() = AdmissionFault::BeforeCommit;
    h.start_err("fails before compact", ErrorCode::ServiceUnavailable)
        .await;
    h.service.compact_session(&h.actor, "s1").await.unwrap();
    wait_gate_idle(&h.service, "s1").await;

    // 4. Dropped AgentAdmissionPermit synchronously removes Reserved from Harness.
    let rec = h
        .service
        .sessions()
        .load_record("s1")
        .await
        .unwrap()
        .unwrap();
    let mut ctx = h
        .service
        .sessions
        .build_agent_context(&rec, AgentTurnRef::new("s1", "dropped-permit-turn"))
        .await
        .unwrap();
    let scope = h.journal.session_scope("s1").await.unwrap().unwrap();
    ctx.session = scope.clone();
    ctx.history_cursor = Some(
        h.journal
            .execution_state(&scope)
            .await
            .unwrap()
            .unwrap()
            .history_cursor,
    );
    let kernel = h
        .service
        .turns()
        .core
        .harness(&talos_agent::ProviderInstanceKey::Shared(
            talos_types::AgentProviderKind::Kernel,
        ))
        .unwrap();
    let make_params = |tid: &str, mid: &str, text: &str| {
        let mut c = ctx.clone();
        c.turn_id = tid.into();
        AgentRunParams {
            session_input: None,
            subagent_limit: None,
            command: None,
            automation_origin: None,
            context: c,
            input: completed_agent_user_input(tid, mid, test_user_input(text), 1).unwrap(),
            intent: agent_protocol::AgentRunIntent::Start,
        }
    };
    let dropped = AgentHarness::start(
        kernel.as_ref(),
        make_params("dropped-permit-turn", "dropped-msg", "dropped"),
    )
    .await
    .unwrap();
    drop(dropped);
    let next = AgentHarness::start(
        kernel.as_ref(),
        make_params("after-drop-turn", "after-msg", "after-drop"),
    )
    .await
    .unwrap();
    drop(next);
    h.service.drain_execution_delivery().await;
}

#[tokio::test]
async fn compact_session_holds_session_gate_excluding_start_and_clear_then_hands_off() {
    let h = build_contention_harness(None).await;
    h.execution.hold_compaction.store(true, Ordering::SeqCst);
    let compact_task = tokio::spawn({
        let (svc, actor) = (h.service.clone(), h.actor.clone());
        async move { svc.compact_session(&actor, "s1").await }
    });
    wait_notify(&h.execution.compaction_reached).await;
    h.blocked().await;
    assert_eq!(h.execution.stream_requests.lock().unwrap().len(), 0);

    h.execution.compaction_release.notify_one();
    compact_task.await.unwrap().unwrap();
    wait_gate_idle(&h.service, "s1").await;

    h.start("after compact").await;
    wait_for_stream_requests(&h.execution, 1).await;
    h.service.drain_execution_delivery().await;
}

#[tokio::test]
async fn queue_owned_dispatch_holds_session_gate_excluding_start_and_clear() {
    let h = build_contention_harness(None).await;
    let session = h
        .service
        .sessions()
        .load_record("s1")
        .await
        .unwrap()
        .unwrap();

    // 1. advance_queue dispatch holds SessionGate and excludes start/clear.
    *h.execution.hold_running_turn.lock().unwrap() = true;
    h.start("turn 1").await;
    wait_for_stream_requests(&h.execution, 1).await;
    assert!(h
        .service
        .turns()
        .queue_command(
            &session,
            agent_protocol::QueueCommand::Add(test_user_input("queued-advance"))
        )
        .await
        .unwrap()
        .started
        .is_none());

    h.execution.hold_provider.store(true, Ordering::SeqCst);
    *h.execution.hold_running_turn.lock().unwrap() = false;
    h.execution.finish_turn.notify_one();
    wait_notify(&h.execution.provider_reached).await;
    h.blocked().await;

    h.execution.hold_provider.store(false, Ordering::SeqCst);
    h.execution.provider_release.notify_one();
    wait_for_stream_requests(&h.execution, 2).await;
    let second_tid = h.execution.stream_requests.lock().unwrap()[1]
        .context
        .turn_id
        .clone();
    h.wait_settled(&second_tid).await;

    // 2. start_queued_message holds SessionGate and excludes start/clear.
    *h.execution.hold_running_turn.lock().unwrap() = true;
    let turn2 = h.start("turn 2 to cancel").await;
    wait_for_stream_requests(&h.execution, 3).await;
    let retained = h
        .service
        .turns()
        .queue_command(
            &session,
            agent_protocol::QueueCommand::Add(test_user_input("queued-manual")),
        )
        .await
        .unwrap();
    assert!(retained.started.is_none() && retained.queue.messages.len() == 1);
    *h.execution.hold_running_turn.lock().unwrap() = false;
    assert_eq!(
        h.service
            .cancel_active_turn(&h.actor, "s1", &turn2.turn_id)
            .await
            .unwrap(),
        talos_agent_api::AgentInterruptOutcome::Cancelled
    );
    wait_gate_idle(&h.service, "s1").await;

    h.execution.hold_provider.store(true, Ordering::SeqCst);
    let start_queued = tokio::spawn({
        let (turns, session) = (h.service.turns().clone(), session);
        async move {
            turns
                .queue_command(
                    &session,
                    agent_protocol::QueueCommand::Start { message_id: None },
                )
                .await
        }
    });
    wait_notify(&h.execution.provider_reached).await;
    h.blocked().await;

    h.execution.hold_provider.store(false, Ordering::SeqCst);
    h.execution.provider_release.notify_one();
    assert!(start_queued.await.unwrap().unwrap().started.is_some());
    wait_for_stream_requests(&h.execution, 4).await;
    h.service.drain_execution_delivery().await;
}

#[tokio::test]
async fn cancel_waiting_and_continuation_serialize_via_session_gate() {
    use talos_types::{QuestionAnswer, UserActionResponse};
    let h = build_contention_harness(None).await;
    let session = h
        .service
        .sessions()
        .load_record("s1")
        .await
        .unwrap()
        .unwrap();
    let answer =
        |t: &str| UserActionResponse::Question(QuestionAnswer::FreeForm { text: t.into() });
    let turn1_id = start_waiting_turn(&h, "act-1", "call-1", "Continue?", 1).await;

    // 1. CancelWaiting holds SessionGate and rejects submit_user_action & dream.
    h.execution
        .hold_cancel_waiting
        .store(true, Ordering::SeqCst);
    let cancel_task = tokio::spawn({
        let (svc, actor, tid) = (h.service.clone(), h.actor.clone(), turn1_id.clone());
        async move { svc.cancel_active_turn(&actor, "s1", &tid).await }
    });
    wait_notify(&h.execution.cancel_waiting_reached).await;
    assert!(h
        .service
        .turns()
        .submit_user_action(session.clone(), &turn1_id, "act-1", answer("yes"), None)
        .await
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    let scope = h
        .service
        .sessions()
        .build_agent_session_context(&session)
        .await
        .unwrap();
    assert!(h
        .service
        .turns()
        .core
        .form_dream_memory(agent_protocol::DreamMemoryParams {
            session: scope,
            after_cursor: None,
            managed: false,
            acknowledge: false
        })
        .await
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));

    h.execution
        .hold_cancel_waiting
        .store(false, Ordering::SeqCst);
    h.execution.cancel_waiting_release.notify_one();
    assert_eq!(
        cancel_task.await.unwrap().unwrap(),
        talos_agent_api::AgentInterruptOutcome::Cancelled
    );
    wait_gate_idle(&h.service, "s1").await;

    // 2. Continuation holding SessionGate rejects CancelWaiting.
    let turn2_id = start_waiting_turn(&h, "act-2", "call-2", "Continue 2?", 2).await;
    h.barriers
        .require_gate_reserved
        .store(true, Ordering::SeqCst);
    *h.barriers.pause_read_state_for_session.lock().unwrap() = Some("s1".into());
    let cont_task = tokio::spawn({
        let (turns, session, tid) = (h.service.turns().clone(), session, turn2_id.clone());
        async move {
            turns
                .submit_user_action(session, &tid, "act-2", answer("resume"), None)
                .await
        }
    });
    wait_notify(&h.barriers.read_state_entered).await;
    assert!(h
        .service
        .cancel_active_turn(&h.actor, "s1", &turn2_id)
        .await
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));

    h.barriers.read_state_release.notify_one();
    cont_task.await.unwrap().unwrap();
    wait_for_stream_requests(&h.execution, 3).await;
    h.service.drain_execution_delivery().await;
}

#[tokio::test]
async fn cancellation_cleanup_handoff_excludes_until_gate_release_then_allows_next_start() {
    let (hook_entered, hook_release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let pause_tid = Arc::new(Mutex::new(Option::<String>::None));
    let gate_hook = Arc::new({
        let (entered, release, pause_tid) = (
            hook_entered.clone(),
            hook_release.clone(),
            pause_tid.clone(),
        );
        move |id: &AgentTurnRef| -> agent_protocol::AgentFuture<'static, ()> {
            let pause = pause_tid.lock().unwrap().as_deref() == Some(id.turn_id.as_str());
            let (entered, release) = (entered.clone(), release.clone());
            Box::pin(async move {
                if pause {
                    entered.notify_one();
                    release.notified().await;
                }
            })
        }
    });

    let h = build_contention_harness(Some(gate_hook)).await;
    *h.execution.hold_running_turn.lock().unwrap() = true;
    let first = h.start("cancel me").await;
    wait_for_stream_requests(&h.execution, 1).await;
    *pause_tid.lock().unwrap() = Some(first.turn_id.clone());

    let cancel_task = tokio::spawn({
        let (svc, actor, tid) = (h.service.clone(), h.actor.clone(), first.turn_id);
        async move { svc.cancel_active_turn(&actor, "s1", &tid).await }
    });
    wait_notify(&hook_entered).await;
    h.start_err("blocked before handoff", ErrorCode::ActiveTurnRunning)
        .await;

    hook_release.notify_one();
    assert_eq!(
        cancel_task.await.unwrap().unwrap(),
        talos_agent_api::AgentInterruptOutcome::Cancelled
    );
    wait_gate_idle(&h.service, "s1").await;

    *h.execution.hold_running_turn.lock().unwrap() = false;
    h.start("after handoff").await;
    wait_for_stream_requests(&h.execution, 2).await;
    h.service.drain_execution_delivery().await;
}

#[tokio::test]
async fn unconfirmed_maintenance_cleanup_marks_session_gate_and_persists_across_restart() {
    let h = build_contention_harness(None).await;
    h.execution.unconfirmed_clear.store(true, Ordering::SeqCst);
    h.clear_err(ErrorCode::RunCleanupUnconfirmed).await;
    h.start_err("blocked", ErrorCode::RunCleanupUnconfirmed)
        .await;
    assert_eq!(h.execution.stream_requests.lock().unwrap().len(), 0);
    h.clear_err(ErrorCode::RunCleanupUnconfirmed).await;

    let session = h
        .service
        .sessions()
        .load_record("s1")
        .await
        .unwrap()
        .unwrap();
    let scope = h
        .service
        .sessions()
        .build_agent_session_context(&session)
        .await
        .unwrap();
    assert!(h
        .service
        .turns()
        .core
        .form_dream_memory(agent_protocol::DreamMemoryParams {
            session: scope.clone(),
            after_cursor: None,
            managed: false,
            acknowledge: false
        })
        .await
        .unwrap_err()
        .is_code(ErrorCode::RunCleanupUnconfirmed));

    let restarted_gate = SessionGate::new(h.gate_dir.clone());
    let new_turn = crate::turns::session_gate::RunAdmission::NewTurn;
    assert!(restarted_gate
        .reserve_turn_ingress(&AgentTurnRef::new("s1", "after-restart"), new_turn)
        .unwrap_err()
        .is_code(ErrorCode::RunCleanupUnconfirmed));
    assert!(restarted_gate
        .reserve_maintenance_ingress("s1")
        .unwrap_err()
        .is_code(ErrorCode::RunCleanupUnconfirmed));

    let recovery_dir = tempfile::tempdir().unwrap();
    let initial_gate = SessionGate::new(recovery_dir.path().join("gate"));
    let crashed_turn = AgentTurnRef::new("s1", "crashed-turn");
    let mut reserved = initial_gate
        .reserve(
            &scope,
            &crashed_turn,
            &uuid::Uuid::new_v4().to_string(),
            &Default::default(),
            new_turn,
        )
        .unwrap();
    reserved.consuming(&crashed_turn).unwrap();
    std::mem::forget(reserved);
    drop(initial_gate);

    let restarted = SessionGate::new(recovery_dir.path().join("gate"));
    assert!(restarted
        .reserve_turn_ingress(&AgentTurnRef::new("s1", "next-turn"), new_turn)
        .unwrap_err()
        .is_code(ErrorCode::RunCleanupUnconfirmed));
    let owner = SessionOwner::new(recovery_dir.path().join("locks"), SessionOwnerKind::Server);
    let observed = restarted.read(&scope).unwrap();
    restarted
        .reconcile_idle_journal(
            &scope,
            &observed,
            &talos_types::SessionHistoryCursor {
                history_generation: 0,
                completed_turn_id: Some("crashed-turn".into()),
                completed_event_sequence: 5,
            },
            &owner,
        )
        .unwrap();
    assert!(restarted
        .reserve_turn_ingress(&AgentTurnRef::new("s1", "next-turn"), new_turn)
        .is_ok());
    h.service.drain_execution_delivery().await;
}

#[tokio::test]
async fn native_history_and_native_fork_source_exclude_via_session_gate() {
    use talos_agent::{
        AgentCapabilities, AgentOperationControl, AgentProvider, AgentResult, AgentSession,
        SessionTurnParams, SessionTurnResult,
    };
    use talos_types::{SessionActivityAction, SessionActivityResponse};

    #[derive(Default)]
    struct GateSlot {
        hold: AtomicBool,
        entered: Notify,
        release: Notify,
    }
    impl GateSlot {
        async fn maybe_pause(&self) {
            if self.hold.load(Ordering::SeqCst) {
                self.entered.notify_one();
                self.release.notified().await;
            }
        }
        fn hold(&self) {
            self.hold.store(true, Ordering::SeqCst);
        }
        fn release(&self) {
            self.hold.store(false, Ordering::SeqCst);
            self.release.notify_one();
        }
    }
    #[derive(Default)]
    struct NativeBarriers {
        activity: GateSlot,
        fork: GateSlot,
        turn: GateSlot,
    }
    #[derive(Clone)]
    struct NativeProvider {
        barriers: Arc<NativeBarriers>,
        capabilities: AgentCapabilities,
    }
    impl AgentProvider for NativeProvider {
        type Session = Self;
        fn capabilities(&self) -> &AgentCapabilities {
            &self.capabilities
        }
        async fn session(
            &self,
            _: AgentSessionContext,
            _: AgentOperationControl,
        ) -> AgentResult<Self::Session> {
            Ok(self.clone())
        }
        async fn shutdown(&self, _: AgentOperationControl) -> AgentResult<()> {
            Ok(())
        }
    }
    impl AgentSession for NativeProvider {
        async fn turn(&self, _: SessionTurnParams) -> AgentResult<SessionTurnResult> {
            self.barriers.turn.maybe_pause().await;
            Ok(SessionTurnResult::Completed {
                stop_reason: talos_agent_api::AgentStopReason::EndTurn,
            })
        }
        async fn activity(
            &self,
            action: SessionActivityAction,
        ) -> AgentResult<Option<SessionActivityResponse>> {
            match action {
                SessionActivityAction::NativeHistory => {
                    self.barriers.activity.maybe_pause().await;
                    Ok(Some(SessionActivityResponse::NativeHistory {
                        messages: vec![],
                    }))
                }
                SessionActivityAction::AccountStatus => {
                    Ok(Some(SessionActivityResponse::AccountStatus {
                        status: talos_types::AgentAccountStatus {
                            authentication: None,
                            billing_mode: None,
                            quota: None,
                        },
                    }))
                }
                _ => unreachable!("unused"),
            }
        }
        async fn compact(
            &self,
            _: talos_agent::SessionCompactionParams,
        ) -> AgentResult<talos_agent::SessionCompactionResult> {
            Ok(talos_agent::SessionCompactionResult {
                usage: Default::default(),
            })
        }
        async fn fork(&self, _: &AgentSessionContext, _: &str) -> AgentResult<bool> {
            self.barriers.fork.maybe_pause().await;
            Ok(true)
        }
        async fn clear(&self, _: AgentOperationControl) -> AgentResult<()> {
            Ok(())
        }
        async fn close(&self, _: AgentOperationControl) -> AgentResult<()> {
            Ok(())
        }
    }
    struct NativeTestEnv {
        inner: Arc<dyn agent_protocol::NodeEnvironment>,
        harnesses: crate::agents::InstanceHarnesses,
        config: Arc<std::sync::RwLock<talos_config::Config>>,
        session_owner: SessionOwner,
    }
    macro_rules! native_env_arm {
        (session_activity, ($param:ident: $ty:ty), $result:ty, $reserve:expr) => {
            fn session_activity(&self, context: agent_protocol::EnvironmentContext, $param: $ty) -> agent_protocol::AgentFuture<'_, AgentResult<$result>> {
                let params = $param;
                Box::pin(async move {
                    let key = talos_agent::ProviderInstanceKey::for_session(params.provider_kind, params.bound_agent_id.as_deref());
                    let workspace = self.config.read().unwrap().resolve_workspace(context.workspace_id.as_deref().unwrap_or("default"), &context.user_id)?;
                    let _owner = (params.action == SessionActivityAction::NativeHistory).then(|| self.session_owner.pin(&params.session_id)).transpose()?;
                    self.harnesses.harness(&key)?.session_activity(AgentSessionContext {
                        provider_kind: params.provider_kind, bound_agent_id: params.bound_agent_id, session_id: params.session_id, workspace, definition: None,
                    }, params.action).await
                })
            }
        };
        ($method:ident, ($($param:ident: $ty:ty)?), $result:ty, $reserve:expr) => {
            fn $method(&self, context: agent_protocol::EnvironmentContext, $($param: $ty,)?) -> agent_protocol::AgentFuture<'_, AgentResult<$result>> { self.inner.$method(context $(, $param)?) }
        };
    }
    macro_rules! expand_native_env { ($(($method:ident, ($($params:ty)?), $result:ty, ($reserve:expr)))*) => { $(native_env_arm!($method, ($(params: $params)?), $result, $reserve);)* }; }
    macro_rules! fwd_env { ($($fn:ident($($arg:ident : $ty:ty),*) -> $ret:ty;)*) => { $(fn $fn(&self, $($arg: $ty),*) -> agent_protocol::AgentFuture<'_, AgentResult<$ret>> { self.inner.$fn($($arg),*) })* }; }
    impl agent_protocol::NodeEnvironment for NativeTestEnv {
        agent_protocol::for_each_environment_method!(expand_native_env);
        fwd_env! {
            read_session_events(p: agent_protocol::AgentSessionEventsParams) -> agent_protocol::AgentSessionEventsResult;
            read_execution_payload(p: agent_protocol::AgentExecutionPayloadParams) -> agent_protocol::AgentExecutionPayloadResult;
            history_generation(s: AgentSessionContext) -> Option<u64>;
            upload_file_stream(c: agent_protocol::EnvironmentContext, r: talos_types::FileUploadRequest, b: agent_protocol::managed_files::FileByteStream) -> talos_types::FileUploadResponse;
            read_file_content(c: agent_protocol::EnvironmentContext, r: talos_types::FileReadRequest, m: u64) -> agent_protocol::managed_files::FileContent;
            worktree(c: agent_protocol::EnvironmentContext, r: talos_types::WorktreeRequest) -> agent_protocol::WorktreeUpdateStream;
        }
    }

    let (store, project_store, nodes, config, pool) = init_test_stores(|_| {}).await;
    let barriers = Arc::new(NativeBarriers::default());
    let provider = NativeProvider {
        barriers: barriers.clone(),
        capabilities: AgentCapabilities {
            native_sessions: true,
            ..AgentCapabilities::default()
        },
    };
    let (mut caps, journal, _) =
        crate::test_support::runtime::execution_capabilities_with_provider(
            pool,
            provider,
            Default::default(),
            SessionMessageQueueService::new(10).unwrap(),
            config.clone(),
            None,
            None,
            None,
        )
        .await;
    let locks_dir = tempfile::tempdir().unwrap();
    let owner = SessionOwner::new(locks_dir.path(), SessionOwnerKind::Server);
    let session_gate = caps.session_gate();
    let harnesses = caps.harnesses().cloned().unwrap();
    let cfg = caps.config().cloned().unwrap();
    let peer = caps.peer_id().unwrap().to_owned();
    let inner = caps.test_fixture_mut().environment.take().unwrap();
    caps.test_fixture_mut().environment =
        Some(crate::computer::local_environment::LocalEnvironment::build(
            Arc::new(NativeTestEnv {
                inner,
                harnesses,
                config: cfg,
                session_owner: owner.clone(),
            }),
            session_gate,
            Some(journal),
            owner.clone(),
            tokio_util::sync::CancellationToken::new(),
            false,
        ));
    let auth = Arc::new(TestAuthService);
    let service = Arc::new(TalosService::with_execution_capabilities(
        nodes,
        store.clone(),
        project_store,
        Arc::new(TimelineEventService::new(store.clone())),
        config,
        auth.clone(),
        auth,
        caps,
    ));
    service.set_session_owner(owner);
    service.set_coordinator_id(peer);
    let actor = Actor::regular("user-1");
    let mut record = test_session();
    record.user_id = actor.user_id.clone();
    store.insert_session_record(&record).await.unwrap();

    let act = |action| {
        service.session_activity(
            &actor,
            talos_types::SessionActivityParams {
                session_id: "s1".into(),
                action,
            },
        )
    };
    let fork = |tid: &str, req: &str| {
        service.fork_session(
            &actor,
            SessionForkRequest {
                session_id: "s1".into(),
                at_turn_id: tid.into(),
                request_id: req.into(),
            },
        )
    };

    let first = start_s1(&service, &actor, "first native turn")
        .await
        .unwrap();
    wait_turn_settled(&service, "s1", &first.turn_id).await;

    // 1. Active Turn excludes NativeHistory and native Fork source; AccountStatus stays unblocked.
    barriers.turn.hold();
    let second = start_s1(&service, &actor, "running native turn")
        .await
        .unwrap();
    wait_notify(&barriers.turn.entered).await;
    assert!(act(SessionActivityAction::NativeHistory)
        .await
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    act(SessionActivityAction::AccountStatus).await.unwrap();
    assert!(fork(&first.turn_id, "fork-while-source-active")
        .await
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    barriers.turn.release();
    wait_turn_settled(&service, "s1", &second.turn_id).await;

    // 2. In-flight NativeHistory holds SessionGate and excludes start_turn.
    barriers.activity.hold();
    let activity_task = tokio::spawn({
        let (svc, actor) = (service.clone(), actor.clone());
        async move {
            svc.session_activity(
                &actor,
                talos_types::SessionActivityParams {
                    session_id: "s1".into(),
                    action: SessionActivityAction::NativeHistory,
                },
            )
            .await
        }
    });
    wait_notify(&barriers.activity.entered).await;
    assert!(start_s1(&service, &actor, "blocked by native history")
        .await
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    barriers.activity.release();
    activity_task.await.unwrap().unwrap();
    wait_gate_idle(&service, "s1").await;

    // 3. In-flight native Fork holds SessionGate on source and target, excluding start on source.
    barriers.fork.hold();
    let fork_task = tokio::spawn({
        let (svc, actor, tid) = (service.clone(), actor.clone(), first.turn_id.clone());
        async move {
            svc.fork_session(
                &actor,
                SessionForkRequest {
                    session_id: "s1".into(),
                    at_turn_id: tid,
                    request_id: "fork-native-1".into(),
                },
            )
            .await
        }
    });
    wait_notify(&barriers.fork.entered).await;
    assert!(service
        .turns()
        .start(AgentTurnRef::new("s1", "blocked-by-native-fork"), async {
            unreachable!()
        })
        .await
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    barriers.fork.release();
    let forked = fork_task.await.unwrap().unwrap();
    wait_gate_idle(&service, "s1").await;

    // 4. Idempotent fork replay succeeds while source is busy and after source deletion.
    barriers.turn.hold();
    let third = start_s1(&service, &actor, "source busy during fork replay")
        .await
        .unwrap();
    wait_notify(&barriers.turn.entered).await;
    assert_eq!(
        fork(&first.turn_id, "fork-native-1").await.unwrap().id,
        forked.id
    );
    barriers.turn.release();
    wait_turn_settled(&service, "s1", &third.turn_id).await;
    service.delete_session(&actor, "s1").await.unwrap();
    assert_eq!(
        fork(&first.turn_id, "fork-native-1").await.unwrap().id,
        forked.id
    );
    service.drain_execution_delivery().await;
}
