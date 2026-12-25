use super::*;

#[tokio::test]
async fn native_history_and_native_fork_source_exclude_via_session_gate() {
    use talos_agent::{
        AgentCapabilities, AgentOperationControl, AgentProvider, AgentResult, AgentSession,
        SessionTurnParams, SessionTurnResult,
    };
    use talos_types::{SessionActivityAction, SessionActivityResponse};

    #[derive(Default)]
    struct NativeBarriers {
        hold_activity: AtomicBool,
        activity_entered: Notify,
        activity_release: Notify,
        hold_fork: AtomicBool,
        fork_entered: Notify,
        fork_release: Notify,
        hold_turn: AtomicBool,
        turn_entered: Notify,
        turn_release: Notify,
        turn_count: AtomicUsize,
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
            self.barriers.turn_count.fetch_add(1, Ordering::SeqCst);
            if self.barriers.hold_turn.load(Ordering::SeqCst) {
                self.barriers.turn_entered.notify_one();
                self.barriers.turn_release.notified().await;
            }
            Ok(SessionTurnResult::Completed {
                stop_reason: talos_agent_api::AgentStopReason::EndTurn,
            })
        }

        async fn activity(
            &self,
            action: SessionActivityAction,
        ) -> AgentResult<SessionActivityResponse> {
            match action {
                SessionActivityAction::NativeHistory => {
                    if self.barriers.hold_activity.load(Ordering::SeqCst) {
                        self.barriers.activity_entered.notify_one();
                        self.barriers.activity_release.notified().await;
                    }
                    Ok(SessionActivityResponse::NativeHistory {
                        messages: Vec::new(),
                    })
                }
                SessionActivityAction::AccountStatus => {
                    Ok(SessionActivityResponse::AccountStatus {
                        status: talos_types::AgentAccountStatus {
                            authentication: None,
                            billing_mode: None,
                            quota: None,
                        },
                    })
                }
                SessionActivityAction::BackgroundWork => {
                    Ok(SessionActivityResponse::BackgroundWork { items: Vec::new() })
                }
                SessionActivityAction::CancelWork { .. } => {
                    unreachable!("CancelWork unused in native contention test")
                }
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

        async fn fork(&self, _: &AgentSessionContext, _: &str) -> AgentResult<()> {
            if self.barriers.hold_fork.load(Ordering::SeqCst) {
                self.barriers.fork_entered.notify_one();
                self.barriers.fork_release.notified().await;
            }
            Ok(())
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
            fn session_activity(
                &self,
                context: agent_protocol::EnvironmentContext,
                $param: $ty,
            ) -> agent_protocol::AgentFuture<'_, AgentResult<$result>> {
                let params = $param;
                Box::pin(async move {
                    let key = talos_agent::ProviderInstanceKey::for_session(
                        params.provider_kind,
                        params.bound_agent_id.as_deref(),
                    );
                    let harness = self.harnesses.harness(&key)?;
                    let workspace = {
                        let config = self.config.read().unwrap();
                        let ws_id = context
                            .workspace_id
                            .as_deref()
                            .unwrap_or("default");
                        config.resolve_workspace(ws_id, &context.user_id)?
                    };
                    let _owner = if params.action == SessionActivityAction::NativeHistory {
                        Some(self.session_owner.pin(&params.session_id)?)
                    } else {
                        None
                    };
                    harness
                        .session_activity(
                            AgentSessionContext {
                                provider_kind: params.provider_kind,
                                bound_agent_id: params.bound_agent_id,
                                session_id: params.session_id,
                                workspace,
                                definition: None,
                            },
                            params.action,
                        )
                        .await
                })
            }
        };
        ($method:ident, ($($param:ident: $ty:ty)?), $result:ty, $reserve:expr) => {
            fn $method(
                &self,
                context: agent_protocol::EnvironmentContext,
                $($param: $ty,)?
            ) -> agent_protocol::AgentFuture<'_, AgentResult<$result>> {
                self.inner.$method(context $(, $param)?)
            }
        };
    }
    macro_rules! expand_native_env {
        ($(($method:ident, ($($params:ty)?), $result:ty, ($reserve:expr)))*) => {
            $(native_env_arm!($method, ($(params: $params)?), $result, $reserve);)*
        };
    }

    impl agent_protocol::NodeEnvironment for NativeTestEnv {
        agent_protocol::for_each_environment_method!(expand_native_env);

        fn read_session_events(
            &self,
            params: agent_protocol::AgentSessionEventsParams,
        ) -> agent_protocol::AgentFuture<'_, AgentResult<agent_protocol::AgentSessionEventsResult>>
        {
            self.inner.read_session_events(params)
        }

        fn read_execution_payload(
            &self,
            params: agent_protocol::AgentExecutionPayloadParams,
        ) -> agent_protocol::AgentFuture<'_, AgentResult<agent_protocol::AgentExecutionPayloadResult>>
        {
            self.inner.read_execution_payload(params)
        }

        fn read_session_execution_state(
            &self,
            session: AgentSessionContext,
        ) -> agent_protocol::AgentFuture<
            '_,
            AgentResult<Option<agent_protocol::SessionExecutionState>>,
        > {
            self.inner.read_session_execution_state(session)
        }

        fn history_generation(
            &self,
            session: AgentSessionContext,
        ) -> agent_protocol::AgentFuture<'_, AgentResult<Option<u64>>> {
            self.inner.history_generation(session)
        }

        fn worktree(
            &self,
            context: agent_protocol::EnvironmentContext,
            request: talos_types::WorktreeRequest,
        ) -> agent_protocol::AgentFuture<'_, AgentResult<agent_protocol::WorktreeUpdateStream>>
        {
            self.inner.worktree(context, request)
        }
    }

    let storage = Arc::new(
        SqliteStorage::new_with_max_connections(":memory:", 1)
            .await
            .unwrap(),
    );
    run_test_migrations(storage.pool()).await;
    let store = Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap());
    let project_store = Arc::new(SqliteProjectStore::new(storage.clone()).await.unwrap());
    let node_store = Arc::new(talos_store::node::SqliteNodeStore::new(&storage));
    node_store
        .upsert_local(NodeStatus::Enabled, chrono::Utc::now().timestamp())
        .await
        .unwrap();
    let nodes = crate::NodeAccess::local(node_store, Default::default());
    let config = test_config();
    let queue = SessionMessageQueueService::new(10).unwrap();
    let native_barriers = Arc::new(NativeBarriers::default());
    let native_provider = NativeProvider {
        barriers: native_barriers.clone(),
        capabilities: AgentCapabilities {
            native_sessions: true,
            ..AgentCapabilities::default()
        },
    };
    let (mut capabilities, journal, _faults) =
        crate::test_support::runtime::execution_capabilities_with_provider(
            storage.pool().clone(),
            native_provider,
            Default::default(),
            queue,
            config.clone(),
            None,
            None,
            None,
        )
        .await;
    let locks_dir = tempfile::tempdir().unwrap();
    let owner = SessionOwner::new(locks_dir.path(), SessionOwnerKind::Server);
    let stopped = tokio_util::sync::CancellationToken::new();
    let local_env = crate::computer::local_environment::LocalEnvironment::build(
        Arc::new(NativeTestEnv {
            inner: capabilities.environment.take().unwrap(),
            harnesses: capabilities.harnesses.clone().unwrap(),
            config: capabilities.config.clone().unwrap(),
            session_owner: owner.clone(),
        }),
        capabilities.session_gate.clone().unwrap(),
        Some(journal.clone()),
        owner.clone(),
        stopped,
        false,
    );
    capabilities.environment = Some(local_env);
    let peer = capabilities.peer_id.clone().unwrap();
    let event_service = Arc::new(TimelineEventService::new(store.clone()));
    let auth = Arc::new(TestAuthService);
    let service = Arc::new(TalosService::with_execution_capabilities(
        nodes,
        store.clone(),
        project_store,
        event_service,
        config,
        auth.clone(),
        auth,
        capabilities,
    ));
    service.set_session_owner(owner);
    service.set_coordinator_id(peer);
    let actor = Actor::regular("user-1");
    let mut record = test_session();
    record.user_id = actor.user_id.clone();
    store.insert_session_record(&record).await.unwrap();

    // Commit Turn 1 so native session has a terminal turn to fork and query.
    let first = service
        .start_turn(
            &actor,
            SessionSource::http(),
            start_turn_request("s1", "first native turn"),
            None,
        )
        .await
        .unwrap();
    if let Some(waiter) = service
        .turns()
        .execution
        .terminal_commit_waiter(&AgentTurnRef::new("s1", &first.turn_id))
    {
        crate::turns::AgentExecutionDriver::wait_for_terminal_commit(waiter)
            .await
            .unwrap();
    }
    wait_gate_idle(&service, "s1").await;

    // 1. Active Turn excludes NativeHistory and native Fork source via SessionGate (ActiveTurnRunning),
    //    while AccountStatus remains unblocked.
    native_barriers.hold_turn.store(true, Ordering::SeqCst);
    let second = service
        .start_turn(
            &actor,
            SessionSource::http(),
            start_turn_request("s1", "running native turn"),
            None,
        )
        .await
        .unwrap();
    tokio::time::timeout(
        Duration::from_secs(2),
        native_barriers.turn_entered.notified(),
    )
    .await
    .unwrap();

    let activity_err = service
        .session_activity(
            &actor,
            talos_types::SessionActivityParams {
                session_id: "s1".into(),
                action: SessionActivityAction::NativeHistory,
            },
        )
        .await
        .unwrap_err();
    assert!(
        activity_err.is_code(ErrorCode::ActiveTurnRunning),
        "expected ActiveTurnRunning, got {activity_err:?}"
    );
    service
        .session_activity(
            &actor,
            talos_types::SessionActivityParams {
                session_id: "s1".into(),
                action: SessionActivityAction::AccountStatus,
            },
        )
        .await
        .expect("non-replaying AccountStatus must stay unblocked");
    let fork_err = service
        .fork_session(
            &actor,
            SessionForkRequest {
                session_id: "s1".into(),
                at_turn_id: first.turn_id.clone(),
                request_id: "fork-while-source-active".into(),
            },
        )
        .await
        .unwrap_err();
    assert!(
        fork_err.is_code(ErrorCode::ActiveTurnRunning),
        "expected ActiveTurnRunning, got {fork_err:?}"
    );

    native_barriers.hold_turn.store(false, Ordering::SeqCst);
    native_barriers.turn_release.notify_one();
    if let Some(waiter) = service
        .turns()
        .execution
        .terminal_commit_waiter(&AgentTurnRef::new("s1", &second.turn_id))
    {
        crate::turns::AgentExecutionDriver::wait_for_terminal_commit(waiter)
            .await
            .unwrap();
    }
    wait_gate_idle(&service, "s1").await;

    // 2. In-flight NativeHistory holds SessionGate and excludes start_turn with ActiveTurnRunning.
    native_barriers.hold_activity.store(true, Ordering::SeqCst);
    let activity_task = tokio::spawn({
        let service = service.clone();
        let actor = actor.clone();
        async move {
            service
                .session_activity(
                    &actor,
                    talos_types::SessionActivityParams {
                        session_id: "s1".into(),
                        action: SessionActivityAction::NativeHistory,
                    },
                )
                .await
        }
    });
    tokio::time::timeout(
        Duration::from_secs(2),
        native_barriers.activity_entered.notified(),
    )
    .await
    .unwrap();
    let start_err = service
        .start_turn(
            &actor,
            SessionSource::http(),
            start_turn_request("s1", "blocked by native history"),
            None,
        )
        .await
        .unwrap_err();
    assert!(
        start_err.is_code(ErrorCode::ActiveTurnRunning),
        "expected ActiveTurnRunning, got {start_err:?}"
    );
    native_barriers.hold_activity.store(false, Ordering::SeqCst);
    native_barriers.activity_release.notify_one();
    activity_task.await.unwrap().unwrap();
    wait_gate_idle(&service, "s1").await;

    // 3. In-flight native Fork holds SessionGate on BOTH source and target, excluding start_turn on source.
    //    Pause at NativeProvider::fork (while both SessionGate reservations are held) and verify
    //    Turn admission on source fails at SessionGate with ActiveTurnRunning.
    native_barriers.hold_fork.store(true, Ordering::SeqCst);
    let fork_task = tokio::spawn({
        let service = service.clone();
        let actor = actor.clone();
        let at_turn_id = first.turn_id.clone();
        async move {
            service
                .fork_session(
                    &actor,
                    SessionForkRequest {
                        session_id: "s1".into(),
                        at_turn_id,
                        request_id: "fork-native-1".into(),
                    },
                )
                .await
        }
    });
    tokio::time::timeout(
        Duration::from_secs(2),
        native_barriers.fork_entered.notified(),
    )
    .await
    .unwrap();
    let source_start_err = service
        .turns()
        .execution
        .start(AgentTurnRef::new("s1", "blocked-by-native-fork"), async {
            unreachable!("SessionGate must reject start before preparation")
        })
        .await
        .unwrap_err();
    assert!(
        source_start_err.is_code(ErrorCode::ActiveTurnRunning),
        "expected ActiveTurnRunning on source, got {source_start_err:?}"
    );
    native_barriers.hold_fork.store(false, Ordering::SeqCst);
    native_barriers.fork_release.notify_one();
    let forked = fork_task.await.unwrap().unwrap();
    wait_gate_idle(&service, "s1").await;

    // 4. Idempotent replay of accepted Fork succeeds even while source is active and after source deletion.
    native_barriers.hold_turn.store(true, Ordering::SeqCst);
    let third = service
        .start_turn(
            &actor,
            SessionSource::http(),
            start_turn_request("s1", "source busy during fork replay"),
            None,
        )
        .await
        .unwrap();
    tokio::time::timeout(
        Duration::from_secs(2),
        native_barriers.turn_entered.notified(),
    )
    .await
    .unwrap();
    let replayed_while_busy = service
        .fork_session(
            &actor,
            SessionForkRequest {
                session_id: "s1".into(),
                at_turn_id: first.turn_id.clone(),
                request_id: "fork-native-1".into(),
            },
        )
        .await
        .expect("idempotent fork replay must succeed even while source is busy");
    assert_eq!(replayed_while_busy.id, forked.id);

    native_barriers.hold_turn.store(false, Ordering::SeqCst);
    native_barriers.turn_release.notify_one();
    if let Some(waiter) = service
        .turns()
        .execution
        .terminal_commit_waiter(&AgentTurnRef::new("s1", &third.turn_id))
    {
        crate::turns::AgentExecutionDriver::wait_for_terminal_commit(waiter)
            .await
            .unwrap();
    }
    wait_gate_idle(&service, "s1").await;
    service.delete_session(&actor, "s1").await.unwrap();
    let replayed_after_delete = service
        .fork_session(
            &actor,
            SessionForkRequest {
                session_id: "s1".into(),
                at_turn_id: first.turn_id,
                request_id: "fork-native-1".into(),
            },
        )
        .await
        .expect("idempotent fork replay must succeed after source deletion");
    assert_eq!(replayed_after_delete.id, forked.id);

    service.drain_execution_delivery().await;
}
