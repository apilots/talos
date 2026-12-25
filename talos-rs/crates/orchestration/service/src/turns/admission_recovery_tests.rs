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
    // Make the actual timeline API unavailable as well as the execution state RPC.
    let config = configured_test_config();
    let manager =
        crate::computer::Manager::new(Arc::new(std::sync::RwLock::new(config.clone())), None);
    let (service, store) = test_application_with_environment(
        TestAgentExecution::fixture(TestAgentExecutionMode::ExecutionStateUnavailable),
        config,
        Some(Arc::new(manager)),
    )
    .await;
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
        use std::sync::atomic::{AtomicUsize, Ordering};
        use talos_agent::AgentHarnessServices;

        run_test_migrations(storage.pool()).await;
        let config = configured_test_config();
        let dir = tempfile::tempdir().unwrap();
        let journal = Arc::new(talos_store::test_fixtures::store_from_pool(
            &dir.path().join("execution.sqlite"),
            storage.pool().clone(),
        ));
        let worktrees = Arc::new(crate::workspace::WorktreeService::new(
            journal.clone(),
            dir.path().to_owned(),
        ));
        let env: Arc<dyn agent_protocol::NodeEnvironment> = Arc::new(
            crate::computer::Manager::new(
                Arc::new(std::sync::RwLock::new(config.clone())),
                Some(std::env::temp_dir()),
            )
            .with_execution_history(journal.clone())
            .with_worktrees(worktrees.clone()),
        );
        struct TestTitleModel(Arc<AtomicUsize>);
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
                self.0.fetch_add(1, Ordering::SeqCst);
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
        let title_router: Arc<dyn talos_llm_provider::LlmProviderRouter> = Arc::new(
            TestTitleRouter(Arc::new(TestTitleModel(title_calls.clone()))),
        );
        let harness = crate::turns::create_agent_harness(
            talos_types::AgentProviderKind::Kernel,
            None,
            TestAgentExecution {
                mode: TestAgentExecutionMode::Accepted,
            },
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
                session_gate: Some(crate::turns::SessionGate::new(dir.path().join("admission"))),
                session_owner: Some(talos_run_control::SessionOwner::new(locks_dir, owner_kind)),
                environment: Some(env),
                peer_id: Some(peer_id.clone()),
                llm_provider_router: Some(title_router),
                ..Default::default()
            },
        );
        std::mem::forget(dir);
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
