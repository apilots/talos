use crate::test_support::service_fixture::*;

#[tokio::test]
async fn timeline_recovery_does_not_settle_this_process_admission() {
    let reached = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let (service, _) = test_application_mode(TestAgentExecutionMode::AdmissionBlocked {
        reached: reached.clone(),
        release: release.clone(),
    })
    .await;
    let service = Arc::new(service);
    let actor = Actor::regular("member-user");
    let session_id = "session-admission-recovery";
    let start_service = service.clone();
    let start_actor = actor.clone();
    let start = tokio::spawn(async move {
        start_service
            .start_turn(
                &start_actor,
                request_source(),
                start_turn_request(session_id, "hello"),
                None,
            )
            .await
    });
    reached.notified().await;

    let recovered = service
        .recover_timeline(
            &actor,
            talos_types::RecoverTimelineRequest {
                session_id: session_id.to_string(),
                after_event_id: None,
                replay_limit: Some(32),
            },
        )
        .await
        .expect("recovery should reuse the live admission owner");

    let active_before = service
        .get_active_turn(&actor, session_id)
        .await
        .unwrap()
        .active_turn
        .expect("the execution admission remains active while delivery is blocked");
    assert_eq!(recovered.active_turn, Some(active_before.active_turn));
    assert!(recovered.replay.events.iter().all(|event| !matches!(
        event.event.agent_event().unwrap().payload,
        CanonicalAgentEventPayload::TurnFailed(_)
    )));

    release.notify_one();
    start.await.unwrap().unwrap();
}

#[tokio::test]
async fn unavailable_execution_cannot_serve_projected_timeline_or_active_turn() {
    // An environment-only product has no journal and cannot synthesize an empty history.
    let config = configured_test_config();
    let storage = talos_store::in_memory_storage().await.unwrap();
    let store = Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap());
    let projects = Arc::new(SqliteProjectStore::new(storage.clone()).await.unwrap());
    let nodes = crate::NodeAccess::local(
        Arc::new(talos_store::node::SqliteNodeStore::new(&storage)),
        Default::default(),
    );
    let manager =
        crate::computer::Manager::new(Arc::new(std::sync::RwLock::new(config.clone())), None);
    let service = TalosService::with_execution_capabilities(
        nodes,
        store.clone(),
        projects,
        Arc::new(TimelineEventService::new(store.clone())),
        config,
        Arc::new(TestAuthService),
        Arc::new(TestAuthService),
        crate::ExecutionCapabilities::with_environment(Arc::new(manager)),
    )
    .unwrap();
    let id = "offline-history";
    let binding = crate::test_support::test_session_record(id);
    let actor = Actor::regular(&binding.user_id);
    store.insert_session_record(&binding).await.unwrap();
    let error = service.get_active_turn(&actor, id).await.unwrap_err();
    assert!(error.is_code(talos_error::ErrorCode::ServiceUnavailable));
    let error = service
        .recover_timeline(
            &actor,
            talos_types::RecoverTimelineRequest {
                session_id: id.into(),
                after_event_id: None,
                replay_limit: Some(32),
            },
        )
        .await
        .unwrap_err();
    assert!(error.is_code(talos_error::ErrorCode::ServiceUnavailable));
}

#[tokio::test]
async fn concurrent_snapshots_do_not_wait_for_execution_reconciliation() {
    let (service, _) = test_application_mode(TestAgentExecutionMode::ExecutionStateBlocked).await;
    let actor = Actor::regular("member-user");
    let id = "concurrent-snapshots";
    service.create_http_session(&actor, id).await.unwrap();
    let (info, active, history) = tokio::time::timeout(Duration::from_secs(2), async {
        tokio::try_join!(
            service.get_session(&actor, id),
            service.get_active_turn(&actor, id),
            service.get_session_history(
                &actor,
                talos_types::SessionHistoryRequest {
                    passive: false,
                    session_id: id.into(),
                    cursor: None,
                    limit: None,
                    sort: None,
                }
            ),
        )
    })
    .await
    .expect("snapshot reads must not start delivery")
    .unwrap();
    assert_eq!(info.id, id);
    assert!(active.active_turn.is_none());
    assert!(history.data.is_empty());
}

#[derive(Default)]
struct TitleLatch {
    identity: std::sync::OnceLock<AgentTurnRef>,
    reached: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

struct TitleFixture {
    service: TalosService,
    store: Arc<SqliteSessionStore>,
    journal: Arc<talos_store::SqliteExecutionStore>,
    actor: Actor,
    title_calls: Arc<std::sync::atomic::AtomicUsize>,
}

impl TitleFixture {
    async fn open(
        storage: Arc<SqliteStorage>,
        locks_dir: &std::path::Path,
        owner_kind: talos_error::SessionOwnerKind,
    ) -> Self {
        Self::open_with_provider(
            storage,
            locks_dir,
            owner_kind,
            TestAgentExecution {
                mode: TestAgentExecutionMode::Accepted,
            },
            None,
        )
        .await
    }

    async fn open_with_provider(
        storage: Arc<SqliteStorage>,
        locks_dir: &std::path::Path,
        owner_kind: talos_error::SessionOwnerKind,
        provider: impl talos_agent::AgentProvider,
        latch: Option<Arc<TitleLatch>>,
    ) -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use talos_agent::AgentHarnessServices;

        run_test_migrations(storage.pool()).await;
        let config = configured_test_config();
        // All owners and restarts share the same execution log and gate markers.
        let journal = Arc::new(talos_store::test_fixtures::store_from_pool(
            &locks_dir.join("execution.sqlite"),
            storage.pool().clone(),
        ));
        let worktrees = Arc::new(crate::workspace::WorktreeService::new(
            journal.clone(),
            locks_dir.to_owned(),
        ));
        let env: Arc<dyn agent_protocol::NodeEnvironment> = Arc::new(
            crate::computer::Manager::new(
                Arc::new(std::sync::RwLock::new(config.clone())),
                Some(std::env::temp_dir()),
            )
            .with_worktrees(worktrees.clone()),
        );
        struct TestTitleModel {
            calls: Arc<AtomicUsize>,
            journal: Arc<talos_store::SqliteExecutionStore>,
            latch: Option<Arc<TitleLatch>>,
        }
        #[async_trait::async_trait]
        impl talos_llm_provider::LlmProvider for TestTitleModel {
            fn name(&self) -> &str {
                "anthropic"
            }
            fn default_model(&self) -> String {
                "claude-sonnet-4-5".into()
            }
            async fn chat(
                &self,
                request: talos_llm_provider::ChatRequest,
            ) -> TalosResult<talos_llm_provider::ChatResponse> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                if let Some(latch) = &self.latch {
                    let identity = latch
                        .identity
                        .get()
                        .expect("title started before provider completion");
                    assert!(self.journal.settlement(identity).await?.is_some());
                    latch.reached.notify_one();
                    latch.release.notified().await;
                }
                Ok(talos_llm_provider::ChatResponse {
                    content: "Recovered Title".into(),
                    reasoning: Default::default(),
                    model: request.model,
                    usage: talos_llm_provider::Usage {
                        prompt_tokens: 11,
                        completion_tokens: 4,
                        total_tokens: 15,
                        ..Default::default()
                    },
                    finish_reason: Some("stop".into()),
                    tool_calls: None,
                })
            }
            async fn stream(
                &self,
                _: talos_llm_provider::ChatRequest,
            ) -> TalosResult<talos_llm_provider::ChatStream> {
                unreachable!()
            }
        }
        struct TestTitleRouter(Arc<TestTitleModel>);
        impl talos_llm_provider::LlmProviderRouter for TestTitleRouter {
            fn provider_for(
                &self,
                _: &talos_types::ModelRef,
            ) -> TalosResult<Arc<dyn talos_llm_provider::LlmProvider>> {
                Ok(self.0.clone())
            }
        }
        let title_calls = Arc::new(AtomicUsize::new(0));
        let title_router: Arc<dyn talos_llm_provider::LlmProviderRouter> =
            Arc::new(TestTitleRouter(Arc::new(TestTitleModel {
                calls: title_calls.clone(),
                journal: journal.clone(),
                latch,
            })));
        let harness = crate::turns::create_agent_harness(
            talos_types::AgentProviderKind::Kernel,
            None,
            provider,
            journal.clone(),
            AgentHarnessServices::default(),
        );
        let key = talos_agent::ProviderInstanceKey::Shared(talos_types::AgentProviderKind::Kernel);
        let peer_id = uuid::Uuid::new_v4().to_string();
        let caps = crate::turns::ExecutionCapabilities::from_test_fixture(
            crate::turns::TestExecutionCapabilities {
                execution_store: Some(journal.clone()),
                harnesses: Some(crate::agents::InstanceHarnesses::new(vec![(key, harness)])),
                config: Some(Arc::new(std::sync::RwLock::new(config.clone()))),
                worktrees: Some(worktrees),
                session_gate: Some(crate::turns::SessionGate::new(locks_dir.join("admission"))),
                session_owner: Some(talos_run_control::SessionOwner::new(locks_dir, owner_kind)),
                environment: Some(env),
                peer_id: Some(peer_id.clone()),
                llm_provider_router: Some(title_router),
                ..Default::default()
            },
        );
        let (service, store) = service_from_caps(storage, &config, caps).await;
        service.set_coordinator_id(peer_id);
        Self {
            service,
            store,
            journal,
            actor: Actor::regular("member-user"),
            title_calls,
        }
    }

    async fn seed_completed_unsettled(&self, sid: &str, tid: &str, with_notice: bool) {
        seed_completed_unsettled_turn(
            &self.service,
            &self.journal,
            &self.actor,
            sid,
            tid,
            with_notice,
        )
        .await;
    }

    async fn assert_reconciled(&self, sid: &str) {
        let ev = self.service.events.event_service();
        assert!(
            ev.delivery_cursor(sid).await.unwrap().is_some()
                && ev.pending_settlements(sid).await.unwrap().is_empty()
        );
        assert_eq!(
            self.store
                .load_hydrated_session(sid)
                .await
                .unwrap()
                .unwrap()
                .title,
            "Recovered Title"
        );
    }

    fn calls(&self) -> usize {
        self.title_calls.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[tokio::test]
async fn runtime_schedules_title_after_commit_without_a_server_request() {
    use crate::test_support::harness::{FakeMode, FakeProvider};
    let home = tempfile::tempdir().unwrap();
    let latch = Arc::new(TitleLatch::default());
    let provider = FakeProvider::new(FakeMode::Release);
    let release_turn = provider.release.clone();
    let owner = TitleFixture::open_with_provider(
        Arc::new(
            SqliteStorage::new_with_max_connections(":memory:", 1)
                .await
                .unwrap(),
        ),
        home.path(),
        talos_error::SessionOwnerKind::Desktop,
        provider,
        Some(latch.clone()),
    )
    .await;
    let sid = "slow-title";
    let started = owner
        .service
        .start_turn(
            &owner.actor,
            request_source(),
            start_turn_request(sid, "Title this conversation"),
            None,
        )
        .await
        .unwrap();
    let identity = AgentTurnRef::new(sid, &started.turn_id);
    latch.identity.set(identity.clone()).unwrap();
    release_turn.notify_one();
    tokio::time::timeout(Duration::from_secs(5), latch.reached.notified())
        .await
        .expect("completion must schedule the title without another request");
    // The live writer drains both progress and settlement before releasing its stream.
    // A slow model may delay acknowledgement of the title effect only.
    assert!(!owner
        .service
        .turns()
        .delivery
        .has_stream_for_turn(&identity));
    let events = owner.service.events.event_service();
    assert!(events.delivery_cursor(sid).await.unwrap().is_some());
    let pending = events.pending_settlements(sid).await.unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].identity, identity);
    latch.release.notify_one();
    tokio::time::timeout(
        Duration::from_secs(5),
        owner.service.drain_execution_delivery(),
    )
    .await
    .expect("the title effect must finish after release");
    owner.assert_reconciled(sid).await;
    assert_eq!(owner.calls(), 1);
}

#[tokio::test]
async fn owner_startup_reconciliation_settles_once_without_reads_and_skips_held_peer() {
    use talos_error::SessionOwnerKind;
    let storage = Arc::new(
        SqliteStorage::new_with_max_connections(":memory:", 1)
            .await
            .unwrap(),
    );
    let locks = tempfile::tempdir().unwrap();
    let owner = TitleFixture::open(storage.clone(), locks.path(), SessionOwnerKind::Desktop).await;
    let peer = TitleFixture::open(storage.clone(), locks.path(), SessionOwnerKind::Tui).await;

    let sid = "startup-reconcile";
    owner.seed_completed_unsettled(sid, "t1", true).await;

    let lease = talos_run_control::SessionOwner::new(locks.path(), SessionOwnerKind::Desktop)
        .pin(sid)
        .unwrap();
    assert_eq!(
        (
            peer.service
                .reconcile_interrupted_deliveries()
                .await
                .unwrap(),
            peer.calls()
        ),
        (0, 0)
    );
    assert!(owner
        .service
        .events
        .event_service()
        .delivery_cursor(sid)
        .await
        .unwrap()
        .is_none());
    drop(lease);

    assert_eq!(
        (
            owner
                .service
                .reconcile_interrupted_deliveries()
                .await
                .unwrap(),
            owner.calls()
        ),
        (1, 1)
    );
    owner.assert_reconciled(sid).await;
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM timeline WHERE session_id = ? AND notice_json IS NOT NULL"
        )
        .bind(sid)
        .fetch_one(storage.pool())
        .await
        .unwrap(),
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM turn_usage WHERE session_id = ?")
            .bind(sid)
            .fetch_one(storage.pool())
            .await
            .unwrap(),
        2
    );

    assert_eq!(
        (
            owner
                .service
                .reconcile_interrupted_deliveries()
                .await
                .unwrap(),
            owner.calls()
        ),
        (0, 1)
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM turn_usage WHERE session_id = ?")
            .bind(sid)
            .fetch_one(storage.pool())
            .await
            .unwrap(),
        2
    );
}

#[tokio::test]
async fn startup_dispatches_pending_return_even_without_session_backlog() {
    use talos_error::SessionOwnerKind;
    let locks = tempfile::tempdir().unwrap();
    let storage = Arc::new(
        SqliteStorage::new_with_max_connections(":memory:", 1)
            .await
            .unwrap(),
    );
    let first = TitleFixture::open(storage.clone(), locks.path(), SessionOwnerKind::Desktop).await;
    first.seed_completed_unsettled("source", "t1", true).await;
    first
        .service
        .reconcile_interrupted_deliveries()
        .await
        .unwrap();
    first.assert_reconciled("source").await;
    // A missing destination exercises dispatch without a live Provider.
    sqlx::query(
        "INSERT INTO agent_decisions(source_offset, request_id)
         SELECT event_offset, 't1' FROM execution_events
         WHERE session_id='source' AND settlement_json IS NOT NULL AND settled=1
         ORDER BY event_offset DESC LIMIT 1",
    )
    .execute(storage.pool())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO agent_operations(operation_id, source_offset, sender, recipient,
            purpose, request_id, target_session, target_generation, revision, brief, created_at)
         SELECT 'return', source_offset, 'worker', 'owner', 'return', request_id,
            'retired', 0, 0, 'done', 1 FROM agent_decisions WHERE request_id='t1'",
    )
    .execute(storage.pool())
    .await
    .unwrap();
    drop(first);

    let restarted =
        TitleFixture::open(storage.clone(), locks.path(), SessionOwnerKind::Desktop).await;
    assert_eq!(
        restarted
            .journal
            .pending_agent_deliveries(None)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        restarted
            .service
            .reconcile_interrupted_deliveries()
            .await
            .unwrap(),
        0
    );
    let state: String =
        sqlx::query_scalar("SELECT state FROM agent_operations WHERE operation_id='return'")
            .fetch_one(storage.pool())
            .await
            .unwrap();
    assert_eq!(state, "failed");
}

#[tokio::test]
async fn ownership_handoff_reconciles_after_peer_crash_via_background_and_acquisition() {
    use talos_error::SessionOwnerKind;
    let storage = Arc::new(
        SqliteStorage::new_with_max_connections(":memory:", 1)
            .await
            .unwrap(),
    );
    let locks = tempfile::tempdir().unwrap();
    let desktop = TitleFixture::open(storage, locks.path(), SessionOwnerKind::Desktop).await;
    let tui_owner = talos_run_control::SessionOwner::new(locks.path(), SessionOwnerKind::Tui);
    let (bg_id, acq_id) = ("handoff-bg", "handoff-acq");
    let (bg_lease, acq_lease) = (
        tui_owner.pin(bg_id).unwrap(),
        tui_owner.pin(acq_id).unwrap(),
    );
    desktop.seed_completed_unsettled(bg_id, "t-bg", false).await;
    desktop
        .seed_completed_unsettled(acq_id, "t-acq", false)
        .await;

    assert_eq!(
        (
            desktop
                .service
                .reconcile_interrupted_deliveries()
                .await
                .unwrap(),
            desktop.calls()
        ),
        (0, 0)
    );

    drop(bg_lease);
    assert_eq!(
        (
            desktop
                .service
                .reconcile_interrupted_deliveries()
                .await
                .unwrap(),
            desktop.calls()
        ),
        (1, 1)
    );
    desktop.assert_reconciled(bg_id).await;

    drop(acq_lease);
    let started = desktop
        .service
        .start_turn(
            &desktop.actor,
            request_source(),
            start_turn_request(acq_id, "next"),
            None,
        )
        .await
        .unwrap();
    assert_eq!(desktop.calls(), 2);
    assert_eq!(
        desktop
            .store
            .load_hydrated_session(acq_id)
            .await
            .unwrap()
            .unwrap()
            .title,
        "Recovered Title"
    );
    desktop
        .service
        .cancel_active_turn(&desktop.actor, acq_id, &started.turn_id)
        .await
        .unwrap();
    desktop.service.drain_execution_delivery().await;
    assert!(desktop
        .service
        .events
        .event_service()
        .pending_settlements(acq_id)
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn reconciliation_advances_past_held_and_failed_sessions_and_wraps_after_restart() {
    use talos_error::SessionOwnerKind;
    use talos_run_control::SessionOwner;
    let locks = tempfile::tempdir().unwrap();
    let db = locks.path().join("execution.sqlite");
    let open_storage = || SqliteStorage::new_with_max_connections(db.to_str().unwrap(), 1);
    let storage = Arc::new(open_storage().await.unwrap());
    let peer = SessionOwner::new(locks.path(), SessionOwnerKind::Tui);
    let desktop =
        TitleFixture::open(storage.clone(), locks.path(), SessionOwnerKind::Desktop).await;
    let (service, journal) = (&desktop.service, &desktop.journal);
    // Insert the last key first to rule out relying on insertion order.
    let mut leases = Vec::new();
    for n in (0..=256).rev() {
        let id = format!("scan-{n:03}");
        desktop
            .seed_completed_unsettled(&id, &format!("t{n}"), true)
            .await;
        if n < 256 {
            leases.push(peer.pin(&id).unwrap());
        }
    }
    assert_eq!(service.reconcile_interrupted_deliveries().await.unwrap(), 0);
    assert!(journal
        .session_needs_reconciliation("scan-256")
        .await
        .unwrap());
    drop(desktop);
    storage.pool().close().await;
    let storage = Arc::new(open_storage().await.unwrap());

    // Reopen the same journal with a fresh scan cursor. The last key of the first
    // page is now available but fails to decode, so progress cannot depend on success.
    let desktop =
        TitleFixture::open(storage.clone(), locks.path(), SessionOwnerKind::Desktop).await;
    let (service, journal) = (&desktop.service, &desktop.journal);
    drop(leases.remove(0));
    let pool = storage.pool();
    let binding: String =
        sqlx::query_scalar("SELECT binding_json FROM sessions WHERE session_key='scan-255'")
            .fetch_one(pool)
            .await
            .unwrap();
    sqlx::query("UPDATE sessions SET binding_json='{}' WHERE session_key='scan-255'")
        .execute(pool)
        .await
        .unwrap();
    assert!(service
        .turns()
        .reconcile_session_delivery_if_owned("scan-255")
        .await
        .is_err());
    assert_eq!(service.reconcile_interrupted_deliveries().await.unwrap(), 0);
    let cloned = service.turns().as_ref().clone();
    assert_eq!(
        cloned.reconciliation_after.lock().await.as_deref(),
        Some("scan-255")
    );
    assert_eq!(cloned.reconcile_interrupted_deliveries().await.unwrap(), 1);
    assert!(!journal
        .session_needs_reconciliation("scan-256")
        .await
        .unwrap());
    assert!(journal
        .session_needs_reconciliation("scan-255")
        .await
        .unwrap());

    sqlx::query("UPDATE sessions SET binding_json=? WHERE session_key='scan-255'")
        .bind(binding)
        .execute(pool)
        .await
        .unwrap();
    drop(leases);
    assert_eq!(
        service.reconcile_interrupted_deliveries().await.unwrap(),
        256
    );
    assert_eq!(service.reconcile_interrupted_deliveries().await.unwrap(), 0);
    assert!(journal
        .sessions_needing_reconciliation(None)
        .await
        .unwrap()
        .0
        .is_empty());
    let notices: (i64, i64) = sqlx::query_as(
        "SELECT COUNT(*), COUNT(DISTINCT session_id) FROM timeline WHERE notice_json IS NOT NULL",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(notices, (257, 257));
    assert_eq!(desktop.calls(), 257);
}

#[tokio::test]
async fn reopened_store_requires_matching_cleanup_and_replays_committed_clear_once() {
    use crate::test_support::recording_provider::{RecordingAgentExecution, RecordingProvider};
    use talos_error::{ErrorCode, SessionOwnerKind};
    use talos_types::AgentProviderKind;

    let home = tempfile::tempdir().unwrap();
    let db = home.path().join("execution.sqlite");
    let open = || SqliteStorage::new_with_max_connections(db.to_str().unwrap(), 1);
    let storage = Arc::new(open().await.unwrap());
    let owner = TitleFixture::open(storage.clone(), home.path(), SessionOwnerKind::Desktop).await;
    let kind = AgentProviderKind::Kernel;
    let execution = Arc::new(RecordingAgentExecution::default());
    execution
        .unconfirmed_clear
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let provider = crate::turns::create_agent_harness(
        kind,
        None,
        RecordingProvider::new(execution),
        owner.journal.clone(),
        Default::default(),
    );
    owner
        .service
        .turns()
        .core
        .harnesses
        .as_ref()
        .unwrap()
        .replace([(talos_agent::ProviderInstanceKey::Shared(kind), provider)]);

    for id in ["retry-clear", "committed-clear"] {
        owner
            .service
            .create_http_session(&owner.actor, id)
            .await
            .unwrap();
        assert!(owner
            .service
            .clear_session(&owner.actor, id)
            .await
            .unwrap_err()
            .is_code(ErrorCode::RunCleanupUnconfirmed));
    }
    drop(owner);
    storage.pool().close().await;
    let storage = Arc::new(open().await.unwrap());
    let restarted =
        TitleFixture::open(storage.clone(), home.path(), SessionOwnerKind::Server).await;
    let service = &restarted.service;
    let actor = &restarted.actor;
    for id in ["retry-clear", "committed-clear"] {
        assert!(service
            .close_session(actor, id)
            .await
            .unwrap_err()
            .is_code(ErrorCode::RunCleanupUnconfirmed));
        let record = service.sessions().load_record(id).await.unwrap().unwrap();
        let scope = service
            .sessions()
            .build_agent_session_context(&record.binding())
            .await
            .unwrap();
        let gate = service.turns().session_gate();
        assert!(!gate.read(&scope).unwrap().handoff_ready);
        if id == "committed-clear" {
            // Crash window after the matching Provider and Store completed, before marker reset.
            let harness = service
                .turns()
                .core
                .harness(&talos_agent::ProviderInstanceKey::Shared(kind))
                .unwrap();
            let _lease = service.turns().pin_session(id).unwrap();
            harness
                .clear_session(scope.clone(), Default::default())
                .await
                .unwrap();
            assert!(!gate.read(&scope).unwrap().handoff_ready);
        }
        service.clear_session(actor, id).await.unwrap();
        let state = gate.read(&scope).unwrap();
        assert!(state.handoff_ready);
        assert!(state.history_cursor.is_cleared_successor_of(0));
    }
    drop(restarted);
    storage.pool().close().await;
    let again = TitleFixture::open(
        Arc::new(open().await.unwrap()),
        home.path(),
        SessionOwnerKind::Server,
    )
    .await;
    for id in ["retry-clear", "committed-clear"] {
        let scope = again.journal.session_scope(id).await.unwrap().unwrap();
        let state = again.service.turns().session_gate().read(&scope).unwrap();
        assert!(state.handoff_ready);
        assert!(state.history_cursor.is_cleared_successor_of(0));
    }
}

#[tokio::test]
async fn swarm_orphan_recovery_waits_for_the_owner_and_skips_public_delivery() {
    use talos_error::SessionOwnerKind;
    use talos_store::test_fixtures::{admit_named_turn, session, start, swarm_plan};
    use talos_types::swarm::{OwnerAction, PlanDecision, SwarmOwner, TaskStatus};
    let locks = tempfile::tempdir().unwrap();
    let storage = Arc::new(
        SqliteStorage::new_with_max_connections(":memory:", 1)
            .await
            .unwrap(),
    );
    let fixture =
        TitleFixture::open(storage.clone(), locks.path(), SessionOwnerKind::Desktop).await;
    let store = &fixture.journal;
    start(store, "source", None, 1).await;
    let owner = SwarmOwner {
        account_id: "alice".into(),
        computer_id: "computer".into(),
        session_id: "source".into(),
    };
    let task = store
        .start_swarm(&owner, "start", "review", &swarm_plan())
        .await
        .unwrap();
    store
        .decide_swarm_plan(
            &owner,
            &PlanDecision {
                task_id: task.task_id.clone(),
                expected_revision: task.revision.clone(),
                action: OwnerAction::Confirm,
                client_request_id: "confirm".into(),
            },
        )
        .await
        .unwrap();
    let target = store
        .next_swarm_dispatch(&owner, &task.task_id)
        .await
        .unwrap()
        .unwrap()
        .reservation;
    let id = store
        .provision_swarm_member(
            &owner,
            &task.task_id,
            &task.revision,
            &target,
            talos_types::AgentProviderKind::Kernel,
        )
        .await
        .unwrap();
    let binding = agent_protocol::AgentSessionContext {
        session_id: id.clone(),
        ..session()
    };
    admit_named_turn(store, &binding, None, 1, &target.assignment_id)
        .await
        .unwrap();
    let turns = fixture.service.turns();
    let state = store.execution_state(&binding).await.unwrap().unwrap();
    turns
        .session_gate()
        .seed_interrupted_turn(
            &binding,
            &state.active_turn.unwrap(),
            &turns.core.require_peer_id().unwrap(),
            &state.history_cursor,
        )
        .unwrap();
    let peer = talos_run_control::SessionOwner::new(locks.path(), SessionOwnerKind::Tui);
    let lease = peer.pin(&id).unwrap();
    assert!(!turns
        .reconcile_session_delivery_if_owned(&id)
        .await
        .unwrap());
    assert_eq!(
        store
            .swarm_snapshot(&owner, &task.task_id)
            .await
            .unwrap()
            .status,
        TaskStatus::Active
    );
    drop(lease);
    assert!(turns
        .reconcile_session_delivery_if_owned(&id)
        .await
        .unwrap());
    assert!(!turns
        .reconcile_session_delivery_if_owned(&id)
        .await
        .unwrap());
    let failed = store.swarm_snapshot(&owner, &task.task_id).await.unwrap();
    assert_eq!(failed.status, TaskStatus::Failed);
    assert_eq!(failed.latest_seq, 1);
    assert_eq!(
        fixture
            .title_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );
    sqlx::query("UPDATE sessions SET delivered_offset=0 WHERE session_key=?")
        .bind(&id)
        .execute(storage.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE execution_events SET settled=0 WHERE session_id=?")
        .bind(&id)
        .execute(storage.pool())
        .await
        .unwrap();
    assert!(turns
        .reconcile_session_delivery_if_owned(&id)
        .await
        .unwrap());
    assert!(!store.session_needs_reconciliation(&id).await.unwrap());
    assert_eq!(
        store.swarm_snapshot(&owner, &task.task_id).await.unwrap(),
        failed
    );
}
