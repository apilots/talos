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

async fn title_reconciliation_fixture(
    storage: Arc<SqliteStorage>,
    title_calls: Arc<std::sync::atomic::AtomicUsize>,
    locks_dir: &std::path::Path,
    owner_kind: talos_error::SessionOwnerKind,
) -> (
    TalosService,
    Arc<SqliteSessionStore>,
    Arc<talos_store::SqliteExecutionStore>,
    Actor,
) {
    use std::sync::atomic::Ordering;
    use talos_agent::{AgentHarnessServices, AgentTitleGenerator};

    run_test_migrations(storage.pool()).await;
    let store = Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap());
    let project_store = Arc::new(SqliteProjectStore::new(storage.clone()).await.unwrap());
    let node_store = Arc::new(talos_store::node::SqliteNodeStore::new(&storage));
    {
        use talos_store::node::NodeStore;
        if node_store
            .get(talos_types::LOCAL_COMPUTER_ID)
            .await
            .unwrap()
            .is_none()
        {
            node_store
                .upsert_local(talos_types::NodeStatus::Enabled, 1)
                .await
                .unwrap();
        }
    }
    let nodes = crate::NodeAccess::local(node_store, Default::default());
    let config = configured_test_config();
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("execution.sqlite");
    let journal = Arc::new(talos_store::test_fixtures::store_from_pool(
        &db_path,
        storage.pool().clone(),
    ));
    let worktrees = Arc::new(crate::workspace::WorktreeService::new(
        journal.clone(),
        dir.path().to_owned(),
    ));
    let gate_dir = tempfile::tempdir().unwrap();
    let session_gate = crate::turns::SessionGate::new(gate_dir.path().join("admission"));
    let environment: Arc<dyn agent_protocol::NodeEnvironment> = Arc::new(
        crate::computer::Manager::new(
            Arc::new(std::sync::RwLock::new(config.clone())),
            Some(std::env::temp_dir()),
        )
        .with_execution_history(journal.clone())
        .with_worktrees(worktrees.clone()),
    );
    let title_store = journal.clone();
    let title_gen: Arc<AgentTitleGenerator> = Arc::new(move |params| {
        let calls = title_calls.clone();
        let store = title_store.clone();
        Box::pin(async move {
            if let Some(existing) = store.read_session_title(&params).await? {
                return Ok(Some(existing));
            }
            calls.fetch_add(1, Ordering::SeqCst);
            let res = agent_protocol::AgentSessionTitleResult {
                outcome: agent_protocol::AgentSessionTitleOutcome::Generated {
                    title: "Recovered Title".into(),
                },
                model_usage: Some(agent_protocol::AgentMemoryModelUsage {
                    request_id: format!("title-req-{}", params.identity.turn_id),
                    model_ref: talos_types::ModelRef {
                        provider: "anthropic".into(),
                        id: "claude-sonnet-4-5".into(),
                    },
                    usage: TokenUsage {
                        input_tokens: 11,
                        output_tokens: 4,
                        total_tokens: 15,
                        ..Default::default()
                    },
                    completed_at: 42,
                    timezone: "UTC".into(),
                }),
            };
            store.save_session_title(&params, &res).await?;
            Ok(Some(res))
        })
    });
    let harness = crate::turns::create_agent_harness(
        talos_types::AgentProviderKind::Kernel,
        None,
        TestAgentExecution {
            mode: TestAgentExecutionMode::Accepted,
        },
        journal.clone(),
        AgentHarnessServices {
            generate_title: Some(title_gen),
            ..Default::default()
        },
    );
    let key = talos_agent::ProviderInstanceKey::Shared(talos_types::AgentProviderKind::Kernel);
    let peer_id = uuid::Uuid::new_v4().to_string();
    let capabilities = crate::turns::ExecutionCapabilities::from_test_fixture(
        crate::turns::TestExecutionCapabilities {
            execution_store: Some(journal.clone()),
            harnesses: Some(crate::agents::InstanceHarnesses::new(vec![(key, harness)])),
            config: Some(Arc::new(std::sync::RwLock::new(config.clone()))),
            worktrees: Some(worktrees),
            session_gate: Some(session_gate),
            session_owner: Some(talos_run_control::SessionOwner::new(locks_dir, owner_kind)),
            environment: Some(environment),
            peer_id: Some(peer_id.clone()),
            ..Default::default()
        },
    );
    std::mem::forget(dir);
    std::mem::forget(gate_dir);
    let auth = Arc::new(TestAuthService);
    let service = TalosService::with_execution_capabilities(
        nodes,
        store.clone(),
        project_store,
        Arc::new(TimelineEventService::new(store.clone())),
        config,
        auth.clone(),
        auth,
        capabilities,
    );
    service.set_coordinator_id(peer_id);
    (service, store, journal, Actor::regular("member-user"))
}

async fn seed_completed_unsettled_turn(
    service: &TalosService,
    journal: &talos_store::SqliteExecutionStore,
    actor: &Actor,
    session_id: &str,
    turn_id: &str,
    with_missing_registration_notice: bool,
) -> AgentSessionContext {
    if service
        .sessions
        .load_record(session_id)
        .await
        .unwrap()
        .is_none()
    {
        service
            .create_http_session(actor, session_id)
            .await
            .unwrap();
    }
    let record = service
        .sessions
        .load_record(session_id)
        .await
        .unwrap()
        .unwrap();
    let identity = AgentTurnRef::new(session_id, turn_id);
    let context = service
        .sessions
        .build_agent_context(&record, identity.clone())
        .await
        .unwrap();
    let scope = context.session.clone();
    let mut user_input = crate::test_support::test_user_input("recover me");
    if with_missing_registration_notice {
        user_input
            .content
            .push(talos_types::AgentUserContent::SkillSelection {
                name: "goal".into(),
                path: "/verified-system/goal/SKILL.md".into(),
            });
    }
    let input = crate::turns::completed_agent_user_input(
        &identity.turn_id,
        &format!("{turn_id}-msg"),
        user_input,
        1_700_000_000,
    )
    .unwrap();
    let events =
        crate::test_support::canonical_user_admission(identity.clone(), input.clone(), 1, true);
    let command = agent_protocol::AgentExecutionCommand::Run {
        params: Box::new(agent_protocol::AgentRunParams {
            session_input: None,
            context,
            input,
            subagent_limit: None,
            command: None,
            automation_origin: None,
            intent: agent_protocol::AgentRunIntent::Start,
        }),
    };
    let mut reducer = agent_protocol::AgentEventReducer::new(identity.clone());
    for event in &events {
        reducer.apply(event.clone()).unwrap();
    }
    journal
        .admit(&scope, &command, events, &reducer.checkpoint())
        .await
        .unwrap();
    let metrics = AgentRunMetrics {
        usage: TokenUsage {
            input_tokens: 4,
            output_tokens: 6,
            total_tokens: 10,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut terminal = Vec::new();
    for payload in [
        CanonicalAgentEventPayload::MetricsUpdated(metrics.clone()),
        CanonicalAgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason: talos_agent_api::AgentStopReason::EndTurn,
        }),
    ] {
        let event = CanonicalAgentEvent {
            identity: identity.clone(),
            sequence: reducer.next_sequence(),
            occurred_at: 1_700_000_001,
            payload,
        };
        reducer.apply(event.clone()).unwrap();
        terminal.push(event);
    }
    journal
        .append(
            &scope,
            terminal,
            &reducer.checkpoint(),
            Some(agent_protocol::AgentExecutionSettlement::Finished {
                missing_registration: with_missing_registration_notice
                    .then_some(talos_types::AutomationMode::Goal),
                metrics,
                memory_usage: vec![],
            }),
        )
        .await
        .unwrap();
    scope
}

#[tokio::test]
async fn owner_startup_reconciliation_settles_once_without_reads_and_skips_held_peer() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use talos_error::SessionOwnerKind;
    use talos_run_control::SessionOwner;

    let storage = Arc::new(
        SqliteStorage::new_with_max_connections(":memory:", 1)
            .await
            .unwrap(),
    );
    let locks = tempfile::tempdir().unwrap();
    let owner_calls = Arc::new(AtomicUsize::new(0));
    let peer_calls = Arc::new(AtomicUsize::new(0));
    let (owner_service, store, journal, actor) = title_reconciliation_fixture(
        storage.clone(),
        owner_calls.clone(),
        locks.path(),
        SessionOwnerKind::Desktop,
    )
    .await;
    let (peer_service, _, _, _) = title_reconciliation_fixture(
        storage.clone(),
        peer_calls.clone(),
        locks.path(),
        SessionOwnerKind::Tui,
    )
    .await;

    let session_id = "startup-reconcile";
    seed_completed_unsettled_turn(&owner_service, &journal, &actor, session_id, "t1", true).await;

    // While owner holds the lease, peer startup reconciliation leaves everything untouched.
    let owner_lease = SessionOwner::new(locks.path(), SessionOwnerKind::Desktop)
        .pin(session_id)
        .unwrap();
    assert_eq!(
        peer_service
            .reconcile_interrupted_deliveries()
            .await
            .unwrap(),
        0
    );
    assert_eq!(peer_calls.load(Ordering::SeqCst), 0);
    assert!(owner_service
        .events
        .event_service()
        .delivery_cursor(session_id)
        .await
        .unwrap()
        .is_none());
    drop(owner_lease);

    // Owner startup reconciliation settles delivery, title, notice, and usage with zero timeline reads.
    assert_eq!(
        owner_service
            .reconcile_interrupted_deliveries()
            .await
            .unwrap(),
        1
    );
    assert_eq!(owner_calls.load(Ordering::SeqCst), 1);
    assert!(owner_service
        .events
        .event_service()
        .delivery_cursor(session_id)
        .await
        .unwrap()
        .is_some());
    assert!(owner_service
        .events
        .event_service()
        .pending_settlements(session_id)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        store
            .load_hydrated_session(session_id)
            .await
            .unwrap()
            .unwrap()
            .title,
        "Recovered Title"
    );
    let notice_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM timeline WHERE session_id = ? AND notice_json IS NOT NULL",
    )
    .bind(session_id)
    .fetch_one(storage.pool())
    .await
    .unwrap();
    assert_eq!(notice_count, 1);
    let usage_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM turn_usage WHERE session_id = ?")
            .bind(session_id)
            .fetch_one(storage.pool())
            .await
            .unwrap();
    assert_eq!(usage_count, 2); // 1 turn usage + 1 title usage

    // Repeat is strictly idempotent.
    assert_eq!(
        owner_service
            .reconcile_interrupted_deliveries()
            .await
            .unwrap(),
        0
    );
    assert_eq!(owner_calls.load(Ordering::SeqCst), 1);
    let usage_count_after: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM turn_usage WHERE session_id = ?")
            .bind(session_id)
            .fetch_one(storage.pool())
            .await
            .unwrap();
    assert_eq!(usage_count_after, 2);
}

#[tokio::test]
async fn ownership_handoff_reconciles_after_peer_crash_via_background_and_acquisition() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use talos_error::SessionOwnerKind;
    use talos_run_control::SessionOwner;

    let storage = Arc::new(
        SqliteStorage::new_with_max_connections(":memory:", 1)
            .await
            .unwrap(),
    );
    let locks = tempfile::tempdir().unwrap();
    let title_calls = Arc::new(AtomicUsize::new(0));
    let (desktop, store, journal, actor) = title_reconciliation_fixture(
        storage.clone(),
        title_calls.clone(),
        locks.path(),
        SessionOwnerKind::Desktop,
    )
    .await;

    let tui_owner = SessionOwner::new(locks.path(), SessionOwnerKind::Tui);
    let bg_id = "handoff-bg";
    let acq_id = "handoff-acq";

    // Simulate TUI holding both sessions when Desktop starts up.
    let tui_bg_lease = tui_owner.pin(bg_id).unwrap();
    let tui_acq_lease = tui_owner.pin(acq_id).unwrap();
    seed_completed_unsettled_turn(&desktop, &journal, &actor, bg_id, "t-bg", false).await;
    seed_completed_unsettled_turn(&desktop, &journal, &actor, acq_id, "t-acq", false).await;

    // Desktop startup skips both held sessions without blocking.
    assert_eq!(desktop.reconcile_interrupted_deliveries().await.unwrap(), 0);
    assert_eq!(title_calls.load(Ordering::SeqCst), 0);

    // TUI crashes on `bg_id` -> bounded background reconciliation pass recovers it with zero reads.
    drop(tui_bg_lease);
    assert_eq!(desktop.reconcile_interrupted_deliveries().await.unwrap(), 1);
    assert_eq!(title_calls.load(Ordering::SeqCst), 1);
    assert!(desktop
        .events
        .event_service()
        .delivery_cursor(bg_id)
        .await
        .unwrap()
        .is_some());
    assert!(desktop
        .events
        .event_service()
        .pending_settlements(bg_id)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        store
            .load_hydrated_session(bg_id)
            .await
            .unwrap()
            .unwrap()
            .title,
        "Recovered Title"
    );

    // TUI crashes on `acq_id` -> on-acquisition mutating op (`start_turn`) reconciles it cleanly.
    drop(tui_acq_lease);
    let started = desktop
        .start_turn(
            &actor,
            request_source(),
            start_turn_request(acq_id, "next"),
            None,
        )
        .await
        .unwrap();
    assert_eq!(title_calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        store
            .load_hydrated_session(acq_id)
            .await
            .unwrap()
            .unwrap()
            .title,
        "Recovered Title"
    );
    desktop
        .cancel_active_turn(&actor, acq_id, &started.turn_id)
        .await
        .unwrap();
    desktop.drain_execution_delivery().await;
    assert!(desktop
        .events
        .event_service()
        .pending_settlements(acq_id)
        .await
        .unwrap()
        .is_empty());
}
