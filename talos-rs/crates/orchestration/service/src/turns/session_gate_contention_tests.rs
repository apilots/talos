use super::*;
use crate::test_support::recording_provider::{
    wait_for_stream_requests, RecordingAgentExecution, RecordingProvider,
};
use crate::test_support::service_fixture::TestAuthService;
use crate::test_support::{run_test_migrations, start_turn_request, test_user_input};
use crate::{Actor, SessionMessageQueueService, TalosService, TimelineEventService};
use agent_protocol::{AgentRunParams, AgentSessionContext, AgentSessionEventsResult};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use talos_agent_api::AgentTurnRef;
use talos_error::{ErrorCode, SessionOwnerKind, TalosError};
use talos_run_control::SessionOwner;
use talos_storage::SqliteStorage;
use talos_store::node::NodeStore;
use talos_store::project::SqliteProjectStore;
use talos_store::session::{SessionStore, SqliteSessionStore};
use talos_types::talos::SessionSource;
use talos_types::{
    ModelRef, ModelSelection, NodeStatus, SessionForkRequest, SessionPatch, UserPermissionMode,
};
use tokio::sync::Notify;

async fn init_test_stores(
    configure: impl FnOnce(&mut talos_config::Config),
) -> (
    Arc<SqliteSessionStore>,
    Arc<SqliteProjectStore>,
    crate::NodeAccess,
    talos_config::Config,
    sqlx::SqlitePool,
) {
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
    let mut config = test_config();
    configure(&mut config);
    (
        store,
        project_store,
        crate::NodeAccess::local(node_store, Default::default()),
        config,
        storage.pool().clone(),
    )
}

#[derive(Default)]
struct CoordinatorBarriers {
    pause_read_state_for_session: Mutex<Option<String>>,
    require_gate_reserved: AtomicBool,
    read_state_entered: Notify,
    read_state_release: Notify,
    pause_fork_for_target: Mutex<Option<String>>,
    fork_entered: Notify,
    fork_release: Notify,
    pause_delivery_for_turn: Mutex<Option<String>>,
    delivery_entered: Notify,
    delivery_release: Notify,
}

struct ContentionHarness {
    service: Arc<TalosService>,
    execution: Arc<RecordingAgentExecution>,
    journal: Arc<talos_store::SqliteExecutionStore>,
    barriers: Arc<CoordinatorBarriers>,
    actor: Actor,
    locks_dir: tempfile::TempDir,
    gate_dir: std::path::PathBuf,
}

async fn build_contention_harness(
    before_gate_release: Option<crate::turns::BeforeGateReleaseHook>,
) -> ContentionHarness {
    build_contention_harness_for(before_gate_release, talos_types::AgentProviderKind::Kernel).await
}

async fn build_contention_harness_for(
    before_gate_release: Option<crate::turns::BeforeGateReleaseHook>,
    provider_kind: talos_types::AgentProviderKind,
) -> ContentionHarness {
    let (store, project_store, nodes, config, pool) = init_test_stores(|cfg| {
        cfg.llm
            .anthropic
            .models
            .push(talos_config::ProviderModelConfig {
                name: "Alt model".to_string(),
                context_window: 32_768,
                ..talos_config::ProviderModelConfig::new("alt-model".to_string())
            });
    })
    .await;

    let execution = Arc::new(RecordingAgentExecution {
        native_sessions: provider_kind == talos_types::AgentProviderKind::Codex,
        ..Default::default()
    });
    let queue = SessionMessageQueueService::new(10).unwrap();
    let (mut capabilities, journal, base_faults) =
        crate::test_support::runtime::execution_capabilities_with_provider(
            pool,
            RecordingProvider::new(execution.clone()),
            execution.admission_fault.clone(),
            queue,
            config.clone(),
            None,
            before_gate_release,
            None,
        )
        .await;
    let peer = capabilities.peer_id().unwrap().to_owned();
    let barriers = Arc::new(CoordinatorBarriers::default());
    let mut faults = crate::test_support::runtime::TestExecutionFaults {
        admission_fault: base_faults.admission_fault.clone(),
        queue_delivery: base_faults.queue_delivery.clone(),
        before_gate_release: base_faults.before_gate_release.clone(),
        _directory: base_faults._directory.clone(),
        ..Default::default()
    };
    let read_barriers = barriers.clone();
    let expected_gate = capabilities.session_gate();
    let gate_for_read = expected_gate.clone();
    faults.pause_read_state = Some(Arc::new(move |session: &AgentSessionContext| {
        let barriers = read_barriers.clone();
        let gate = gate_for_read.clone();
        let session_id = session.session_id.clone();
        Box::pin(async move {
            let should_pause = barriers
                .pause_read_state_for_session
                .lock()
                .unwrap()
                .as_deref()
                == Some(session_id.as_str())
                && (!barriers.require_gate_reserved.load(Ordering::SeqCst)
                    || gate.is_reserved(&session_id));
            if should_pause {
                barriers
                    .require_gate_reserved
                    .store(false, Ordering::SeqCst);
                *barriers.pause_read_state_for_session.lock().unwrap() = None;
                barriers.read_state_entered.notify_one();
                barriers.read_state_release.notified().await;
            }
        })
    }));
    let fork_barriers = barriers.clone();
    faults.pause_fork = Some(Arc::new(move |target_id: &str| {
        let barriers = fork_barriers.clone();
        let target_id = target_id.to_owned();
        Box::pin(async move {
            let should_pause = barriers.pause_fork_for_target.lock().unwrap().as_deref()
                == Some(target_id.as_str());
            if should_pause {
                *barriers.pause_fork_for_target.lock().unwrap() = None;
                barriers.fork_entered.notify_one();
                barriers.fork_release.notified().await;
            }
        })
    }));
    let delivery_barriers = barriers.clone();
    faults.pause_delivery = Some(Arc::new(move |page: &AgentSessionEventsResult| {
        let barriers = delivery_barriers.clone();
        let target_turn = barriers.pause_delivery_for_turn.lock().unwrap().clone();
        let has_terminal = target_turn.is_some_and(|turn_id| {
            page.events.iter().any(|fact| {
                fact.event.identity.turn_id == turn_id && fact.event.payload.is_terminal()
            })
        });
        Box::pin(async move {
            if has_terminal {
                *barriers.pause_delivery_for_turn.lock().unwrap() = None;
                barriers.delivery_entered.notify_one();
                barriers.delivery_release.notified().await;
            }
        })
    }));
    let gate_dir = base_faults
        ._directory
        .as_ref()
        .unwrap()
        .path()
        .join("execution-admission");
    capabilities.test_fixture_mut().test_faults = Some(Arc::new(faults));
    let event_service = Arc::new(TimelineEventService::new(store.clone()));
    let auth = Arc::new(TestAuthService);
    let service = Arc::new(
        TalosService::with_execution_capabilities(
            nodes,
            store.clone(),
            project_store,
            event_service,
            config,
            auth.clone(),
            auth,
            capabilities,
        )
        .unwrap(),
    );
    assert!(service.turns().session_gate().shares_state(&expected_gate));
    let locks_dir = tempfile::tempdir().unwrap();
    service.set_session_owner(SessionOwner::new(
        locks_dir.path(),
        SessionOwnerKind::Server,
    ));

    let actor = Actor::regular("user-1");
    let mut record = test_session();
    record.provider_kind = provider_kind;
    record.user_id = actor.user_id.clone();
    store.insert_session_record(&record).await.unwrap();
    service.set_coordinator_id(peer.clone());
    let runtime_handle = crate::test_support::automation::AutomationHarness::new(
        service.turns().clone(),
        service
            .session_automation
            .clone()
            .expect("contention harness automation"),
        peer,
    );
    let runtime: crate::test_support::runtime::TestRuntimeSlot = Default::default();
    let _ = runtime.set(runtime_handle);
    *execution.execution_store.lock().unwrap() = Some(journal.clone());

    ContentionHarness {
        service,
        execution,
        journal,
        barriers,
        actor,
        locks_dir,
        gate_dir,
    }
}

#[tokio::test]
async fn start_reserves_session_gate_before_preparation_and_excludes_start_queue_and_maintenance() {
    let harness = build_contention_harness(None).await;
    let prep_entered = Arc::new(Notify::new());
    let prep_release = Arc::new(Notify::new());
    let competing_prep_calls = Arc::new(AtomicUsize::new(0));

    let first_identity = AgentTurnRef::new("s1", "turn-first");
    let second_identity = AgentTurnRef::new("s1", "turn-second");
    let first_session = harness
        .service
        .sessions()
        .load_record("s1")
        .await
        .unwrap()
        .unwrap();
    let first_context = harness
        .service
        .sessions()
        .build_agent_context(&first_session, first_identity.clone())
        .await
        .unwrap();

    let first_task = tokio::spawn({
        let turns = harness.service.turns().clone();
        let entered = prep_entered.clone();
        let release = prep_release.clone();
        let identity = first_identity.clone();
        async move {
            turns
                .execution()
                .start(identity, async move {
                    entered.notify_one();
                    release.notified().await;
                    Ok(AgentRunParams {
                        child_start: None,
                        agent_origin: None,
                        session_input: None,
                        subagent_limit: None,
                        command: None,
                        automation_origin: None,
                        context: first_context,
                        input: completed_agent_user_input(
                            "turn-first",
                            "msg-first",
                            test_user_input("first"),
                            1,
                        )?,
                        intent: agent_protocol::AgentRunIntent::Start,
                    })
                })
                .await
        }
    });

    tokio::time::timeout(Duration::from_secs(2), prep_entered.notified())
        .await
        .expect("first start must reach preparation while holding SessionGate");

    // Competing start must fail BEFORE running its preparation closure.
    let competing_err = harness
        .service
        .turns()
        .execution()
        .start(second_identity, {
            let calls = competing_prep_calls.clone();
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                unreachable!("competing preparation must not run")
            }
        })
        .await
        .expect_err("competing start must be rejected by SessionGate");
    assert!(competing_err.is_code(ErrorCode::ActiveTurnRunning));
    assert_eq!(competing_prep_calls.load(Ordering::SeqCst), 0);

    // Competing queue add/start must not dispatch while SessionGate is reserved.
    let queue_reply = harness
        .service
        .turns()
        .queue_command(
            &first_session,
            agent_protocol::QueueCommand::Add(test_user_input("queued")),
        )
        .await
        .unwrap();
    assert!(queue_reply.started.is_none());
    let queue_start_err = harness
        .service
        .turns()
        .queue_command(
            &first_session,
            agent_protocol::QueueCommand::Start { message_id: None },
        )
        .await
        .unwrap_err();
    assert!(queue_start_err.is_code(ErrorCode::ActiveTurnRunning));
    assert_eq!(harness.execution.stream_requests.lock().unwrap().len(), 0);

    // Competing maintenance (clear / delete / settings / idle-maintenance) must fail immediately.
    assert!(harness
        .service
        .clear_session(&harness.actor, "s1")
        .await
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    assert!(harness
        .service
        .delete_session(&harness.actor, "s1")
        .await
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    assert!(harness
        .service
        .patch_session(
            &harness.actor,
            "s1",
            SessionPatch {
                conf: Some(talos_types::SessionConf {
                    user_permission_mode: Some(UserPermissionMode::AskForApproval),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    let ran_idle = Arc::new(AtomicBool::new(false));
    assert_eq!(
        harness
            .service
            .run_idle_execution_maintenance("s1", {
                let ran_idle = ran_idle.clone();
                move |_| async move {
                    ran_idle.store(true, Ordering::SeqCst);
                    Ok(())
                }
            })
            .await
            .unwrap(),
        None
    );
    assert!(!ran_idle.load(Ordering::SeqCst));

    // Delete queued message before releasing so Turn 1 settles cleanly without auto-dispatching.
    let msg_id = queue_reply.queue.messages[0].id.clone();
    harness
        .service
        .turns()
        .queue_command(&first_session, agent_protocol::QueueCommand::Delete(msg_id))
        .await
        .unwrap();

    prep_release.notify_one();
    let completion = first_task.await.unwrap().unwrap();
    completion.await.unwrap().unwrap();

    // After Turn 1 finishes, a new start runs cleanly.
    harness
        .service
        .start_turn(
            &harness.actor,
            SessionSource::http(),
            start_turn_request("s1", "after first"),
            None,
        )
        .await
        .unwrap();
    wait_for_stream_requests(&harness.execution, 2).await;
    harness.service.drain_execution_delivery().await;
}

#[tokio::test]
async fn preparation_failure_and_aborted_task_release_session_gate_cleanly() {
    let harness = build_contention_harness(None).await;

    // Preparation failure releases SessionGate immediately.
    let first_err = harness
        .service
        .turns()
        .execution()
        .start(AgentTurnRef::new("s1", "fail-prep"), async {
            Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "injected preparation failure",
            ))
        })
        .await
        .expect_err("failed preparation must propagate error");
    assert!(first_err.is_code(ErrorCode::InvalidRequest));

    // Aborted start task during preparation releases SessionGate immediately.
    let entered = Arc::new(Notify::new());
    let task = tokio::spawn({
        let turns = harness.service.turns().clone();
        let entered = entered.clone();
        async move {
            turns
                .execution()
                .start(AgentTurnRef::new("s1", "aborted-prep"), async move {
                    entered.notify_one();
                    std::future::pending::<TalosResult<AgentRunParams>>().await
                })
                .await
        }
    });
    entered.notified().await;
    task.abort();
    let _ = task.await;

    // Subsequent start succeeds cleanly.
    harness
        .service
        .start_turn(
            &harness.actor,
            SessionSource::http(),
            start_turn_request("s1", "after failed and aborted prep"),
            None,
        )
        .await
        .unwrap();
    wait_for_stream_requests(&harness.execution, 1).await;
    harness.service.drain_execution_delivery().await;
}

#[tokio::test]
async fn maintenance_clear_delete_settings_and_fork_reserve_before_preparation_and_exclude_starts()
{
    let harness = build_contention_harness(None).await;

    // 1. Clear holds SessionGate before preparation and excludes start & queue.
    *harness
        .barriers
        .pause_read_state_for_session
        .lock()
        .unwrap() = Some("s1".into());
    let clear_task = tokio::spawn({
        let service = harness.service.clone();
        let actor = harness.actor.clone();
        async move { service.clear_session(&actor, "s1").await }
    });
    harness.barriers.read_state_entered.notified().await;
    assert!(harness
        .service
        .start_turn(
            &harness.actor,
            SessionSource::http(),
            start_turn_request("s1", "blocked during clear"),
            None,
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    harness.barriers.read_state_release.notify_one();
    clear_task.await.unwrap().unwrap();

    // 2. Settings patch holds SessionGate before preparation and excludes start.
    *harness
        .barriers
        .pause_read_state_for_session
        .lock()
        .unwrap() = Some("s1".into());
    let patch_task = tokio::spawn({
        let service = harness.service.clone();
        let actor = harness.actor.clone();
        async move {
            service
                .patch_session(
                    &actor,
                    "s1",
                    SessionPatch {
                        conf: Some(talos_types::SessionConf {
                            model_selection: Some(ModelSelection::without_reasoning(ModelRef {
                                provider: "anthropic".to_string(),
                                id: "alt-model".to_string(),
                            })),
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                )
                .await
        }
    });
    harness.barriers.read_state_entered.notified().await;
    assert!(harness
        .service
        .start_turn(
            &harness.actor,
            SessionSource::http(),
            start_turn_request("s1", "blocked during settings patch"),
            None,
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    harness.barriers.read_state_release.notify_one();
    patch_task.await.unwrap().unwrap();

    // Run one Turn so s1 has a completed turn to fork from.
    let first = harness
        .service
        .start_turn(
            &harness.actor,
            SessionSource::http(),
            start_turn_request("s1", "turn to fork"),
            None,
        )
        .await
        .unwrap();
    wait_for_stream_requests(&harness.execution, 1).await;
    if let Some(waiter) = harness
        .service
        .turns()
        .delivery
        .terminal_commit_waiter(&AgentTurnRef::new("s1", &first.turn_id))
    {
        crate::turns::DeliveryTracker::wait_for_terminal_commit(waiter)
            .await
            .unwrap();
    }
    while harness.service.turns().session_gate().is_reserved("s1") {
        tokio::task::yield_now().await;
    }

    // 3. Fork reserves target SessionGate before fork execution and excludes start on target.
    let fork_request = SessionForkRequest {
        session_id: "s1".into(),
        at_turn_id: first.turn_id.clone(),
        request_id: "fork-req-1".into(),
    };
    let key = serde_json::to_vec(&(
        &harness.actor.user_id,
        &fork_request.session_id,
        &fork_request.request_id,
    ))
    .unwrap();
    let hash = <sha2::Sha256 as sha2::Digest>::digest(key);
    let fork_target_id = uuid::Builder::from_custom_bytes(hash[..16].try_into().unwrap())
        .into_uuid()
        .to_string();

    *harness.barriers.pause_fork_for_target.lock().unwrap() = Some(fork_target_id.clone());
    let fork_task = tokio::spawn({
        let service = harness.service.clone();
        let actor = harness.actor.clone();
        async move { service.fork_session(&actor, fork_request).await }
    });
    harness.barriers.fork_entered.notified().await;
    // Target SessionGate is reserved while fork execution is in flight.
    assert!(harness
        .service
        .turns()
        .session_gate()
        .reserve_maintenance_ingress(&fork_target_id)
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    // Competing fork with same request_id serializes on fork key and replays the same child.
    let replay_task = tokio::spawn({
        let service = harness.service.clone();
        let actor = harness.actor.clone();
        let turn_id = first.turn_id.clone();
        async move {
            service
                .fork_session(
                    &actor,
                    SessionForkRequest {
                        session_id: "s1".into(),
                        at_turn_id: turn_id,
                        request_id: "fork-req-1".into(),
                    },
                )
                .await
        }
    });
    *harness.barriers.pause_fork_for_target.lock().unwrap() = None;
    harness.barriers.fork_release.notify_one();
    let forked = fork_task.await.unwrap().unwrap();
    let replayed = replay_task.await.unwrap().unwrap();
    assert_eq!(forked.id, fork_target_id);
    assert_eq!(replayed.id, fork_target_id);

    // 4. Delete holds SessionGate before preparation and excludes start.
    *harness
        .barriers
        .pause_read_state_for_session
        .lock()
        .unwrap() = Some("s1".into());
    let delete_task = tokio::spawn({
        let service = harness.service.clone();
        let actor = harness.actor.clone();
        async move { service.delete_session(&actor, "s1").await }
    });
    harness.barriers.read_state_entered.notified().await;
    let err = harness
        .service
        .start_turn(
            &harness.actor,
            SessionSource::http(),
            start_turn_request("s1", "blocked during delete"),
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(
        err.error_code(),
        ErrorCode::ActiveTurnRunning,
        "unexpected error: {err:?}"
    );
    harness.barriers.read_state_release.notify_one();
    assert!(delete_task.await.unwrap().unwrap());
}

#[tokio::test]
async fn pause_after_terminal_commit_blocks_start_until_gate_release_then_allows_start_during_blocked_delivery(
) {
    let gate_hook_entered = Arc::new(Notify::new());
    let gate_hook_release = Arc::new(Notify::new());
    let pause_turn_id = Arc::new(Mutex::new(Option::<String>::None));

    let gate_hook = Arc::new({
        let entered = gate_hook_entered.clone();
        let release = gate_hook_release.clone();
        let pause_turn_id = pause_turn_id.clone();
        move |identity: &AgentTurnRef| -> agent_protocol::AgentFuture<'static, ()> {
            let should_pause =
                pause_turn_id.lock().unwrap().as_deref() == Some(identity.turn_id.as_str());
            let entered = entered.clone();
            let release = release.clone();
            Box::pin(async move {
                if should_pause {
                    entered.notify_one();
                    release.notified().await;
                }
            })
        }
    });

    let harness = build_contention_harness(Some(gate_hook)).await;
    *harness.execution.hold_running_turn.lock().unwrap() = true;
    let first = harness
        .service
        .start_turn(
            &harness.actor,
            SessionSource::http(),
            start_turn_request("s1", "turn 1"),
            None,
        )
        .await
        .unwrap();
    let first_ref = AgentTurnRef::new("s1", &first.turn_id);
    *pause_turn_id.lock().unwrap() = Some(first.turn_id.clone());
    *harness.barriers.pause_delivery_for_turn.lock().unwrap() = Some(first.turn_id.clone());

    // Finish Turn 1 in provider so terminal event commits to journal, then pause BEFORE SessionGate release.
    harness.execution.finish_turn.notify_one();
    tokio::time::timeout(Duration::from_secs(2), gate_hook_entered.notified())
        .await
        .expect("Turn 1 must commit terminal event and reach SessionGate release barrier");
    assert_eq!(harness.journal.active_turn_state("s1").await.unwrap(), None);

    // Phase A: Terminal committed in journal, SessionGate NOT released yet -> competing start MUST fail.
    let blocked_err = harness
        .service
        .start_turn(
            &harness.actor,
            SessionSource::http(),
            start_turn_request("s1", "blocked before gate release"),
            None,
        )
        .await
        .expect_err("start must fail before SessionGate cleanup and release");
    assert!(blocked_err.is_code(ErrorCode::ActiveTurnRunning));

    // Phase B: Release SessionGate hook -> driver cleans & releases SessionGate ->
    // Turn 1 enters deliver_final_events and pauses at delivery barrier.
    gate_hook_release.notify_one();
    tokio::time::timeout(
        Duration::from_secs(2),
        harness.barriers.delivery_entered.notified(),
    )
    .await
    .expect("Turn 1 must enter final delivery while SessionGate is released");

    // Start Turn 2 while Turn 1's slow delivery is still blocked!
    let second = harness
        .service
        .start_turn(
            &harness.actor,
            SessionSource::http(),
            start_turn_request("s1", "turn 2 during slow delivery"),
            None,
        )
        .await
        .expect(
            "Turn 2 must start after SessionGate release even while Turn 1 delivery is blocked",
        );
    wait_for_stream_requests(&harness.execution, 2).await;
    let second_ref = AgentTurnRef::new("s1", &second.turn_id);
    assert!(harness
        .service
        .turns()
        .is_turn_execution_active(&second_ref));
    assert!(!harness.service.turns().is_turn_execution_active(&first_ref));

    // Phase C: Unblock Turn 1's late delivery/completion callback; Turn 2's stream and reservation
    // MUST remain intact (execution_id and owner-token fenced).
    harness.barriers.delivery_release.notify_one();
    // Yield/wait until Turn 1's completion cannot disturb Turn 2.
    tokio::task::yield_now().await;
    assert!(harness
        .service
        .turns()
        .is_turn_execution_active(&second_ref));
    let third_err = harness
        .service
        .start_turn(
            &harness.actor,
            SessionSource::http(),
            start_turn_request("s1", "blocked by turn 2"),
            None,
        )
        .await
        .expect_err(
            "Turn 2's reservation must still exclude Turn 3 after Turn 1 callback finishes",
        );
    assert!(third_err.is_code(ErrorCode::ActiveTurnRunning));

    harness.execution.finish_turn.notify_one();
    tokio::time::timeout(
        Duration::from_secs(2),
        harness.service.drain_execution_delivery(),
    )
    .await
    .unwrap();
    assert!(!harness
        .service
        .turns()
        .is_turn_execution_active(&second_ref));
}

#[tokio::test]
async fn second_process_session_owner_exclusion_with_deterministic_barriers() {
    let harness = build_contention_harness(None).await;
    *harness.execution.hold_running_turn.lock().unwrap() = true;
    let _first = harness
        .service
        .start_turn(
            &harness.actor,
            SessionSource::http(),
            start_turn_request("s1", "held by server"),
            None,
        )
        .await
        .unwrap();
    wait_for_stream_requests(&harness.execution, 1).await;

    // A second process (different SessionOwner instance on the same lock root) is refused with SessionHeld.
    let second_process = SessionOwner::new(harness.locks_dir.path(), SessionOwnerKind::Tui);
    let peer_service = build_contention_harness(None).await.service;
    peer_service.set_session_owner(second_process);

    let err = peer_service
        .start_turn(
            &harness.actor,
            SessionSource::http(),
            start_turn_request("s1", "competing process"),
            None,
        )
        .await
        .expect_err("second process must fail with SessionHeld");
    assert!(err.is_code(ErrorCode::SessionHeld));

    // Once Process A finishes and releases its SessionOwner lease, Process B succeeds.
    harness.execution.finish_turn.notify_one();
    tokio::time::timeout(
        Duration::from_secs(2),
        harness.service.drain_execution_delivery(),
    )
    .await
    .unwrap();
    peer_service
        .start_turn(
            &harness.actor,
            SessionSource::http(),
            start_turn_request("s1", "acquired after release"),
            None,
        )
        .await
        .expect("second process succeeds once first releases SessionOwner");
    tokio::time::timeout(
        Duration::from_secs(2),
        peer_service.drain_execution_delivery(),
    )
    .await
    .unwrap();
}

async fn wait_gate_idle(service: &TalosService, session_id: &str) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while service.turns().session_gate().is_reserved(session_id) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("SessionGate must become idle");
}

async fn wait_turn_settled(service: &TalosService, session_id: &str, turn_id: &str) {
    if let Some(waiter) = service
        .turns()
        .delivery
        .terminal_commit_waiter(&AgentTurnRef::new(session_id, turn_id))
    {
        crate::turns::DeliveryTracker::wait_for_terminal_commit(waiter)
            .await
            .unwrap();
    }
    wait_gate_idle(service, session_id).await;
}

impl ContentionHarness {
    async fn start(&self, text: &str) -> talos_types::StartTurnResponse {
        start_s1(&self.service, &self.actor, text).await.unwrap()
    }
    async fn start_err(&self, text: &str, code: ErrorCode) {
        let err = start_s1(&self.service, &self.actor, text)
            .await
            .unwrap_err();
        assert!(err.is_code(code), "expected {code:?}, got {err:?}");
    }
    async fn clear_err(&self, code: ErrorCode) {
        let err = self
            .service
            .clear_session(&self.actor, "s1")
            .await
            .unwrap_err();
        assert!(err.is_code(code), "expected {code:?}, got {err:?}");
    }
    async fn blocked(&self) {
        self.start_err("blocked", ErrorCode::ActiveTurnRunning)
            .await;
        self.clear_err(ErrorCode::ActiveTurnRunning).await;
    }
    async fn wait_settled(&self, turn_id: &str) {
        wait_turn_settled(&self.service, "s1", turn_id).await;
    }
}

async fn start_s1(
    service: &TalosService,
    actor: &Actor,
    text: &str,
) -> crate::ServiceResult<talos_types::StartTurnResponse> {
    service
        .start_turn(
            actor,
            SessionSource::http(),
            start_turn_request("s1", text),
            None,
        )
        .await
}

async fn wait_notify(notify: &Notify) {
    tokio::time::timeout(Duration::from_secs(2), notify.notified())
        .await
        .unwrap();
}

#[path = "session_gate_barrier_tests.rs"]
mod barrier_tests;
