use super::*;
use crate::coordinator::AgentCoordinator;
use crate::test_support::recording_provider::{
    wait_for_stream_requests, RecordingAgentCoordinator, RecordingAgentExecution, RecordingProvider,
};
use crate::test_support::{run_test_migrations, start_turn_request, test_user_input};
use crate::{Actor, SessionMessageQueueService, TalosService, TimelineEventService};
use agent_protocol::{
    AgentAdmission, AgentContext, AgentInputParams, AgentInterruptParams, AgentRunExecution,
    AgentRunParams, AgentSessionContext, AgentSessionEventsParams, AgentSessionEventsResult,
    AgentSessionForkParams, SessionExecutionState,
};
use async_trait::async_trait;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use talos_agent_api::{AgentInterruptOutcome, AgentTurnRef};
use talos_auth::{AuthService, RequestIdentity, UserDto, UserService};
use talos_error::{ErrorCode, SessionOwnerKind, TalosError, TalosResult};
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

struct TestAuthService;

#[async_trait]
impl AuthService for TestAuthService {
    async fn logout(&self, _actor: &RequestIdentity) -> TalosResult<()> {
        Ok(())
    }

    async fn verify_access_token(&self, token: &str) -> TalosResult<RequestIdentity> {
        Ok(RequestIdentity {
            user_id: token.to_string(),
            username: None,
            role: talos_auth::UserRole::User,
            user_type: Default::default(),
            auth_disabled: false,
            access_token: Some(token.to_string()),
        })
    }
}

#[async_trait]
impl UserService for TestAuthService {
    async fn get_current_user(&self, actor: &RequestIdentity) -> TalosResult<UserDto> {
        Ok(UserDto {
            user_id: actor.user_id.clone(),
            username: actor
                .username
                .clone()
                .unwrap_or_else(|| actor.user_id.clone()),
            email: None,
            role: actor.role,
            r#type: talos_auth::UserType::Free,
            disabled: false,
            created_at: 0,
            updated_at: 0,
        })
    }
}

#[derive(Default)]
struct CoordinatorBarriers {
    pause_read_state_for_session: Mutex<Option<String>>,
    read_state_entered: Notify,
    read_state_release: Notify,
    pause_fork_for_target: Mutex<Option<String>>,
    fork_entered: Notify,
    fork_release: Notify,
    pause_delivery_for_turn: Mutex<Option<String>>,
    delivery_entered: Notify,
    delivery_release: Notify,
}

struct BarrierCoordinator {
    delegate: Arc<dyn AgentCoordinator>,
    barriers: Arc<CoordinatorBarriers>,
}

#[async_trait]
impl AgentCoordinator for BarrierCoordinator {
    fn session_gate(&self) -> Option<crate::turn::session_gate::SessionGate> {
        self.delegate.session_gate()
    }

    async fn resolve_agent(
        &self,
        params: crate::coordinator::AgentSelectionParams,
    ) -> TalosResult<String> {
        self.delegate.resolve_agent(params).await
    }

    async fn ensure_new_session_eligible(
        &self,
        agent_id: &str,
        user_id: &str,
        target_node_id: Option<&str>,
    ) -> TalosResult<()> {
        self.delegate
            .ensure_new_session_eligible(agent_id, user_id, target_node_id)
            .await
    }

    async fn local_environment(
        &self,
        node_id: &str,
        user_id: &str,
    ) -> TalosResult<Arc<dyn agent_protocol::NodeEnvironment>> {
        self.delegate.local_environment(node_id, user_id).await
    }

    async fn session_harness(
        &self,
        context: &AgentSessionContext,
    ) -> TalosResult<Arc<dyn agent_protocol::AgentHarness>> {
        self.delegate.session_harness(context).await
    }

    async fn read_session_execution_state(
        &self,
        session: AgentSessionContext,
    ) -> TalosResult<Option<SessionExecutionState>> {
        let should_pause = self
            .barriers
            .pause_read_state_for_session
            .lock()
            .unwrap()
            .as_deref()
            == Some(session.session_id.as_str());
        if should_pause {
            *self.barriers.pause_read_state_for_session.lock().unwrap() = None;
            self.barriers.read_state_entered.notify_one();
            self.barriers.read_state_release.notified().await;
        }
        self.delegate.read_session_execution_state(session).await
    }

    async fn read_session_events(
        &self,
        params: AgentSessionEventsParams,
    ) -> TalosResult<AgentSessionEventsResult> {
        let page = self.delegate.read_session_events(params).await?;
        let target_turn = self
            .barriers
            .pause_delivery_for_turn
            .lock()
            .unwrap()
            .clone();
        if let Some(turn_id) = target_turn {
            let has_terminal = page.events.iter().any(|fact| {
                fact.event.identity.turn_id == turn_id && fact.event.payload.is_terminal()
            });
            if has_terminal {
                *self.barriers.pause_delivery_for_turn.lock().unwrap() = None;
                self.barriers.delivery_entered.notify_one();
                self.barriers.delivery_release.notified().await;
            }
        }
        Ok(page)
    }

    async fn start(&self, params: AgentRunParams) -> TalosResult<AgentRunExecution> {
        self.delegate.start(params).await
    }

    async fn submit_input(&self, params: AgentInputParams) -> TalosResult<AgentAdmission> {
        self.delegate.submit_input(params).await
    }

    async fn interrupt(&self, params: AgentInterruptParams) -> TalosResult<AgentInterruptOutcome> {
        self.delegate.interrupt(params).await
    }

    async fn compact_session(&self, context: AgentContext) -> TalosResult<AgentRunExecution> {
        self.delegate.compact_session(context).await
    }

    async fn clear_session(
        &self,
        params: AgentSessionContext,
        expected: talos_types::SessionHistoryCursor,
    ) -> TalosResult<()> {
        self.delegate.clear_session(params, expected).await
    }

    async fn retire_session(
        &self,
        params: AgentSessionContext,
        expected: talos_types::SessionHistoryCursor,
    ) -> TalosResult<()> {
        self.delegate.retire_session(params, expected).await
    }

    async fn close_session(
        &self,
        params: AgentSessionContext,
        expected: talos_types::SessionHistoryCursor,
    ) -> TalosResult<()> {
        self.delegate.close_session(params, expected).await
    }

    async fn fork_session_history(&self, params: AgentSessionForkParams) -> TalosResult<i64> {
        let should_pause = self
            .barriers
            .pause_fork_for_target
            .lock()
            .unwrap()
            .as_deref()
            == Some(params.target.session_id.as_str());
        if should_pause {
            *self.barriers.pause_fork_for_target.lock().unwrap() = None;
            self.barriers.fork_entered.notify_one();
            self.barriers.fork_release.notified().await;
        }
        self.delegate.fork_session_history(params).await
    }

    async fn session_subagents(
        &self,
        root: AgentSessionContext,
        page: talos_types::SessionSubagentsRequest,
    ) -> TalosResult<agent_protocol::ChildPage> {
        self.delegate.session_subagents(root, page).await
    }

    async fn automation(
        &self,
        context: AgentContext,
        command: agent_protocol::AutomationCommand,
    ) -> TalosResult<agent_protocol::AutomationReply> {
        self.delegate.automation(context, command).await
    }

    async fn session_send(
        &self,
        context: AgentContext,
        owner: String,
        request: talos_types::SessionSendRequest,
    ) -> TalosResult<talos_types::SessionSendResponse> {
        self.delegate.session_send(context, owner, request).await
    }

    async fn message_queue(
        &self,
        context: AgentContext,
        command: agent_protocol::QueueCommand,
    ) -> TalosResult<agent_protocol::QueueReply> {
        self.delegate.message_queue(context, command).await
    }

    async fn generate_session_title(
        &self,
        params: agent_protocol::AgentSessionTitleParams,
    ) -> TalosResult<Option<agent_protocol::AgentSessionTitleResult>> {
        self.delegate.generate_session_title(params).await
    }

    async fn form_dream_memory(
        &self,
        params: agent_protocol::DreamMemoryParams,
    ) -> TalosResult<agent_protocol::DreamMemoryResult> {
        self.delegate.form_dream_memory(params).await
    }
}

struct ContentionHarness {
    service: Arc<TalosService>,
    execution: Arc<RecordingAgentExecution>,
    journal: Arc<talos_store::SqliteExecutionStore>,
    barriers: Arc<CoordinatorBarriers>,
    actor: Actor,
    locks_dir: tempfile::TempDir,
}

async fn build_contention_harness(
    before_gate_release: Option<crate::execution::BeforeGateReleaseHook>,
) -> ContentionHarness {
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

    let mut config = test_config();
    config
        .llm
        .anthropic
        .models
        .push(talos_config::ProviderModelConfig {
            name: "Alt model".to_string(),
            context_window: 32_768,
            ..talos_config::ProviderModelConfig::new("alt-model".to_string())
        });

    let execution = Arc::new(RecordingAgentExecution::default());
    let queue = SessionMessageQueueService::new(10).unwrap();
    let runtime = crate::test_runtime::TestRuntimeSlot::default();
    let (durable, journal) = crate::test_runtime::durable_with_provider_and_gate_hook(
        storage.pool().clone(),
        Arc::new(RecordingAgentCoordinator),
        RecordingProvider::new(execution.clone()),
        execution.admission_fault.clone(),
        queue,
        config.clone(),
        runtime.clone(),
        before_gate_release,
        None,
    )
    .await;
    let coordinator = crate::test_support::with_local_environment(
        durable,
        Arc::new(
            crate::manager::Manager::new(
                Arc::new(std::sync::RwLock::new(config.clone())),
                Some(std::env::temp_dir()),
            )
            .with_execution_history(journal.clone())
            .with_worktrees(Arc::new(crate::workspace::WorktreeService::new(
                journal.clone(),
                config.talos_paths().talos_home.clone(),
            ))),
        ),
    );
    let barriers = Arc::new(CoordinatorBarriers::default());
    let coordinator: Arc<dyn AgentCoordinator> = Arc::new(BarrierCoordinator {
        delegate: coordinator,
        barriers: barriers.clone(),
    });
    let coordinator_gate = coordinator.session_gate().expect("shared SessionGate");
    let event_service = Arc::new(TimelineEventService::new(store.clone()));
    let auth = Arc::new(TestAuthService);
    let service = Arc::new(TalosService::new(
        coordinator,
        nodes,
        store.clone(),
        project_store,
        event_service,
        config,
        auth.clone(),
        auth,
    ));
    assert!(service
        .turns()
        .session_gate()
        .shares_state(&coordinator_gate));
    let locks_dir = tempfile::tempdir().unwrap();
    service.set_session_owner(SessionOwner::new(
        locks_dir.path(),
        SessionOwnerKind::Server,
    ));

    let actor = Actor::regular("user-1");
    let mut record = test_session();
    record.user_id = actor.user_id.clone();
    store.insert_session_record(&record).await.unwrap();
    let scope = service
        .sessions()
        .build_agent_session_context(&record)
        .await
        .unwrap();
    service
        .sessions()
        .coordinator
        .session_harness(&scope)
        .await
        .unwrap();
    service.set_coordinator_id(runtime.get().unwrap().coordinator_id().to_owned());
    *execution.execution_store.lock().unwrap() = Some(journal.clone());
    *execution.runtime.lock().unwrap() = Arc::downgrade(&runtime);

    ContentionHarness {
        service,
        execution,
        journal,
        barriers,
        actor,
        locks_dir,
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
                .execution
                .start(identity, async move {
                    entered.notify_one();
                    release.notified().await;
                    Ok(AgentRunParams {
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
        .execution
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
        .execution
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
                .execution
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
        .execution
        .terminal_commit_waiter(&AgentTurnRef::new("s1", &first.turn_id))
    {
        crate::turn::AgentExecutionDriver::wait_for_terminal_commit(waiter)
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
    // Competing fork with same request_id fails on SessionGate without entering fork execution.
    assert!(harness
        .service
        .fork_session(
            &harness.actor,
            SessionForkRequest {
                session_id: "s1".into(),
                at_turn_id: first.turn_id.clone(),
                request_id: "fork-req-1".into(),
            },
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    harness.barriers.fork_release.notify_one();
    let forked = fork_task.await.unwrap().unwrap();
    assert_eq!(forked.id, fork_target_id);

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

    // Phase B: Release SessionGate hook -> ExecutionEngine cleans & releases SessionGate ->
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
