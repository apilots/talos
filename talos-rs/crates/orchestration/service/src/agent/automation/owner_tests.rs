//! A disconnected management client must not own any part of the Agent scan.
use super::*;
use crate::create_agent_harness;
use crate::manager::{plugins::PluginManagerService, Manager};
use crate::runtime::ExecutionHost;
use crate::turn_test_support::{
    context, open_journal, run_params, FakeMode, FakeProvider, TEST_AGENT_ID,
};
use agent_protocol::{AutomationCommand, AutomationCommandAction as Action};
use std::sync::RwLock;
use std::time::Duration;
use talos_config::{Config, TalosPaths, WorkspaceDefinition};
use talos_types::{AutomationAction, AutomationTurnOrigin, GoalAction};

fn config(home: &std::path::Path) -> Arc<RwLock<Config>> {
    Arc::new(RwLock::new(
        Config::default()
            .with_runtime_paths(TalosPaths::from_home(home.to_owned()))
            .with_workspace_definition(WorkspaceDefinition::new("workspace-1", "/tmp")),
    ))
}

async fn wait_until<F, Fut>(mut ready: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    tokio::time::timeout(Duration::from_secs(5), async {
        while !ready().await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

async fn execution_host(
    home: &tempfile::TempDir,
    store: Arc<talos_store::SqliteExecutionStore>,
    agent: Option<&str>,
    peer: &str,
) -> (Arc<ExecutionHost>, FakeProvider) {
    let settings = config(home.path());
    let plugins =
        PluginManagerService::with_manager(talos_plugin::PluginManager::with_state_store(
            settings.read().unwrap().agent.kernel.plugins.clone(),
            talos_plugin::PluginStateStore::new(home.path().join("plugin-state")),
        ));
    let manager = Arc::new(
        Manager::new(settings.clone(), Some(home.path().into()))
            .with_plugin_manager(plugins)
            .with_execution_history(store.clone()),
    );
    let provider = FakeProvider::new(FakeMode::Release);
    let provider = provider
        .clone()
        .with_capabilities(agent_protocol::AgentCapabilities {
            rich_input: vec![agent_protocol::AgentUserContentKind::SkillSelection],
            ..talos_agent::AgentProvider::capabilities(&provider).clone()
        });
    let harness = create_agent_harness(
        talos_types::AgentProviderKind::Kernel,
        agent,
        provider.clone(),
        store.clone(),
        Default::default(),
    );
    let key = talos_agent::ProviderInstanceKey::for_session(
        talos_types::AgentProviderKind::Kernel,
        agent,
    );
    let data_dir = settings.read().unwrap().talos_paths().data_dir.clone();
    let session_gate = crate::turn::SessionGate::new(data_dir.join("execution-admission"));
    let binder: crate::turn::LocalResourceBinder =
        Arc::new(|_| Box::pin(async { Ok(Box::new(()) as Box<dyn Send>) }));
    let host = Arc::new(ExecutionHost {
        driver: Default::default(),
        session_owner: talos_run_control::SessionOwner::new(
            data_dir.join("session-locks"),
            talos_error::SessionOwnerKind::Server,
        ),
        session_gate: session_gate.clone(),
        environment: manager.clone(),
        binder: binder.clone(),
        resources: None,
        finished: tokio_util::sync::CancellationToken::new(),
        kind: talos_error::SessionOwnerKind::Server,
        scan_scope: std::sync::Mutex::new(agent_protocol::SessionScanScope::Disabled),
        automation_started: std::sync::atomic::AtomicBool::new(false),
    });
    let capabilities = crate::turn::ExecutionCapabilities {
        execution_store: Some(store),
        harnesses: Some(crate::agent::InstanceHarnesses::new(vec![(key, harness)])),
        config: Some(settings),
        resource_binder: Some(binder),
        session_gate: Some(session_gate),
        session_owner: Some(host.session_owner()),
        environment: Some(manager),
        host: Some(host.clone()),
        peer_id: Some(peer.to_owned()),
        ..Default::default()
    };
    let storage = talos_store::in_memory_storage().await.unwrap();
    let session_store = Arc::new(
        talos_store::session::SqliteSessionStore::new(storage.clone())
            .await
            .unwrap(),
    );
    let project_store = Arc::new(
        talos_store::project::SqliteProjectStore::new(storage)
            .await
            .unwrap(),
    );
    let sessions = Arc::new(crate::session::SessionService::new(
        session_store.clone(),
        project_store,
        None,
        &capabilities,
    ));
    let events = Arc::new(crate::TimelineEventService::new(session_store));
    let driver = crate::turn::AgentExecutionDriver::new(capabilities, events, sessions);
    host.install_driver(driver);
    (host, provider)
}

async fn management_driver(
    entry: &crate::runtime::ExecutionManagement,
) -> crate::turn::AgentExecutionDriver {
    let storage = talos_store::in_memory_storage().await.unwrap();
    let session_store = Arc::new(
        talos_store::session::SqliteSessionStore::new(storage.clone())
            .await
            .unwrap(),
    );
    let project_store = Arc::new(
        talos_store::project::SqliteProjectStore::new(storage)
            .await
            .unwrap(),
    );
    let capabilities = entry.execution_capabilities();
    let sessions = Arc::new(crate::session::SessionService::new(
        session_store.clone(),
        project_store,
        None,
        &capabilities,
    ));
    let events = Arc::new(crate::TimelineEventService::new(session_store));
    crate::turn::AgentExecutionDriver::new(capabilities, events, sessions)
}

fn command(action: Action) -> AutomationCommand {
    AutomationCommand {
        owner: "user-1".into(),
        action,
    }
}

fn create_goal() -> AutomationCommand {
    command(Action::Execute(AutomationAction::Goal {
        action: GoalAction::Create {
            objective: "inspect".into(),
            token_budget: None,
        },
    }))
}

async fn exercise_local() {
    let home = tempfile::tempdir().unwrap();
    let store = open_journal(home.path()).await;
    let peer = uuid::Uuid::new_v4().to_string();
    let (host, provider) = execution_host(&home, store.clone(), Some(TEST_AGENT_ID), &peer).await;
    let executor = host.execution().unwrap();
    let initial = context(AgentTurnRef::new("autonomous", ""));
    let reply = executor
        .automation_command(initial, create_goal())
        .await
        .unwrap();
    let goal = reply.snapshot.goal.as_ref().unwrap();
    assert_eq!(
        crate::agent::automation::next_due_at(&reply.snapshot),
        Some(goal.created_at + talos_types::AUTOMATION_INITIAL_DELAY_SECONDS)
    );
    let service = executor.automation_service().unwrap();
    // Exercise an idle settings change and generation reset without
    // deleting the definition or manually scheduling its next Turn.
    let mut changed = context(AgentTurnRef::new("autonomous", ""));
    changed.permission_mode = Some(talos_types::UserPermissionMode::AskForApproval);
    executor
        .message_queue_command(
            changed.clone(),
            agent_protocol::QueueCommand::RefreshBinding,
        )
        .await
        .unwrap();
    let saved = service
        .store
        .binding("autonomous")
        .await
        .unwrap()
        .unwrap()
        .1;
    assert_eq!(saved.permission_mode, changed.permission_mode);
    executor
        .maintain_session(
            changed.session,
            Default::default(),
            crate::turn::agent_execution::SessionMaintenance::Clear,
        )
        .await
        .unwrap();
    assert!(store
        .active_turn_state("autonomous")
        .await
        .unwrap()
        .is_none());
    host.set_automation_scan_scope(agent_protocol::SessionScanScope::All);
    let identity = tokio::time::timeout(Duration::from_secs(18), async {
        loop {
            if let Some((identity, _)) = store.active_turn_state("autonomous").await.unwrap() {
                break identity;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("Execution runtime should schedule without any further request");
    let origin = store
        .turn_automation_origin(&identity)
        .await
        .unwrap()
        .unwrap()
        .origin;
    assert!(matches!(origin, AutomationTurnOrigin::Goal { goal_id, .. } if goal_id == goal.id));
    let (_, _, registered, peer) = service.store.binding("autonomous").await.unwrap().unwrap();
    assert!(!registered);
    assert_eq!(
        executor
            .durable_state(&context(identity.clone()).session)
            .await
            .unwrap()
            .coordinator_id,
        Some(peer)
    );
    host.finished.cancel();
    provider.release.notify_one();
    wait_until(|| async { store.settlement(&identity).await.unwrap().is_some() }).await;
    wait_until(|| async {
        service
            .store
            .pending_settlements(Some("autonomous"))
            .await
            .unwrap()
            .is_empty()
    })
    .await;
}
#[tokio::test]
async fn local_execution_advances_a_goal_without_management_requests() {
    exercise_local().await;
}

#[tokio::test]
async fn cli_management_joins_live_and_closed_execution_without_admitting_turns() {
    use agent_protocol::QueueCommand;
    use talos_types::{GoalStatus, LoopAction, LoopStatus};
    let home = tempfile::tempdir().unwrap();
    let settings = config(home.path()).read().unwrap().clone();
    let peer = uuid::Uuid::new_v4().to_string();
    let (lease, journal) = crate::runtime::ExecutionStartup::personal(&settings)
        .await
        .unwrap()
        .initialize()
        .await
        .unwrap();
    let (host, _) = execution_host(&home, journal, None, &peer).await;
    let executor = host.execution().unwrap();
    let store = &executor.automation_service().unwrap().store;
    let entry = crate::runtime::ExecutionManagement::open(&settings, peer.clone())
        .await
        .unwrap()
        .unwrap();
    let client = management_driver(&entry).await;
    let mut goal = context(AgentTurnRef::new("goal", ""));
    goal.session.bound_agent_id = None;
    let mut task = goal.clone();
    task.session.session_id = "loop".into();
    let goal_id = executor
        .automation_command(goal.clone(), create_goal())
        .await
        .unwrap()
        .snapshot
        .goal
        .unwrap()
        .id;
    let create_loop = command(Action::Execute(AutomationAction::Loop {
        action: LoopAction::Create {
            prompt: "review".into(),
            schedule: talos_types::LoopSchedule::ModelDecided {},
        },
    }));
    let loop_id = executor
        .automation_command(task.clone(), create_loop)
        .await
        .unwrap()
        .snapshot
        .loops
        .remove(0)
        .id;
    let held = executor.session_owner_opt().unwrap().pin("goal").unwrap();
    let paused = client
        .automation_command(
            goal.clone(),
            command(Action::Execute(AutomationAction::Goal {
                action: GoalAction::Pause { goal_id },
            })),
        )
        .await
        .unwrap();
    assert_eq!(paused.snapshot.goal.unwrap().status, GoalStatus::Paused);
    assert!(client
        .message_queue_command(goal.clone(), QueueCommand::RefreshBinding)
        .await
        .unwrap_err()
        .is_code(ErrorCode::SessionHeld));
    task.model_selection.model_ref.id = "changed".into();
    client
        .message_queue_command(task.clone(), QueueCommand::RefreshBinding)
        .await
        .unwrap();
    assert_eq!(
        store
            .binding("loop")
            .await
            .unwrap()
            .unwrap()
            .1
            .model_selection,
        task.model_selection
    );
    drop(held);
    let held = executor.session_owner_opt().unwrap().pin("loop").unwrap();
    client
        .automation_command(
            task,
            command(Action::Execute(AutomationAction::Loop {
                action: LoopAction::Stop {
                    loop_id: loop_id.clone(),
                },
            })),
        )
        .await
        .unwrap();
    assert_eq!(
        store.loop_task(&loop_id).await.unwrap().status,
        LoopStatus::Stopped
    );
    let mut forbidden = run_params(AgentTurnRef::new("goal", "forbidden"), "message");
    forbidden.context.session = goal.session.clone();
    assert!(client
        .start(AgentTurnRef::new("goal", "forbidden"), async {
            Ok(forbidden)
        })
        .await
        .is_err());
    drop((held, client, entry, host, lease));
    let reopened = crate::runtime::ExecutionManagement::open(&settings, peer)
        .await
        .unwrap()
        .unwrap();
    let reopened_driver = management_driver(&reopened).await;
    let snapshot = reopened_driver
        .automation_command(goal, command(Action::Snapshot))
        .await
        .unwrap()
        .snapshot;
    assert_eq!(snapshot.goal.unwrap().status, GoalStatus::Paused);
}

#[tokio::test]
async fn failed_binding_updates_keep_queued_dispatch_and_automation() {
    use agent_protocol::QueueCommand;
    use talos_types::UserPermissionMode;
    let home = tempfile::tempdir().unwrap();
    let store = open_journal(home.path()).await;
    let peer = uuid::Uuid::new_v4().to_string();
    let (host, _) = execution_host(&home, store.clone(), Some(TEST_AGENT_ID), &peer).await;
    let executor = host.execution().unwrap();
    let initial = context(AgentTurnRef::new("patch", ""));
    executor
        .automation_command(initial.clone(), create_goal())
        .await
        .unwrap();
    executor
        .message_queue
        .add(
            "patch",
            talos_types::AgentUserInput {
                content: vec![talos_types::AgentUserContent::Text {
                    text: "queued".into(),
                }],
            },
        )
        .unwrap();
    let winner = UserPermissionMode::AskForApproval;
    let mut committed = initial.clone();
    committed.permission_mode = Some(winner);
    executor
        .message_queue_command(committed.clone(), QueueCommand::RefreshBinding)
        .await
        .unwrap();
    let binding = executor.bind_session(committed, &peer).unwrap();

    // A rejected queue command must leave both the gate and the pending dispatch untouched.
    assert!(executor
        .message_queue_command(initial.clone(), QueueCommand::Delete("missing".into()))
        .await
        .unwrap_err()
        .is_code(ErrorCode::ResourceNotFound));
    assert!(executor.current_queue_binding(&binding));

    // Fail a plain refresh after the idle gate has installed the candidate binding.
    let db = sqlx::SqlitePool::connect_with(
        sqlx::sqlite::SqliteConnectOptions::new().filename(home.path().join("execution.sqlite")),
    )
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER reject_refresh BEFORE UPDATE ON automation_sessions
        BEGIN SELECT RAISE(FAIL, 'automation write failed'); END",
    )
    .execute(&db)
    .await
    .unwrap();
    assert!(executor
        .message_queue_command(initial.clone(), QueueCommand::RefreshBinding)
        .await
        .unwrap_err()
        .is_code(ErrorCode::InternalError));
    assert!(executor.current_queue_binding(&binding));

    // An automation can retain a live binding when the user queue is empty.
    let queued = executor.message_queue.list("patch").unwrap();
    let reply = executor
        .message_queue_command(
            binding.context().clone(),
            QueueCommand::Delete(queued.messages[0].id.clone()),
        )
        .await
        .unwrap();
    assert!(reply.queue.messages.is_empty());
    assert!(executor.current_queue_binding(&binding));
    assert!(executor
        .message_queue_command(initial.clone(), QueueCommand::RefreshBinding)
        .await
        .unwrap_err()
        .is_code(ErrorCode::InternalError));
    assert!(executor.current_queue_binding(&binding));
    let saved = executor
        .automation_service()
        .unwrap()
        .store
        .binding("patch")
        .await
        .unwrap()
        .unwrap()
        .1;
    assert_eq!(saved.permission_mode, Some(winner));
}
