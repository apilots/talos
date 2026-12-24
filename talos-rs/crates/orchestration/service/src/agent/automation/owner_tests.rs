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

fn execution_host(
    home: &tempfile::TempDir,
    store: Arc<talos_store::SqliteExecutionStore>,
    agent: Option<&str>,
) -> (Arc<ExecutionHost>, FakeProvider) {
    let settings = config(home.path());
    let plugins =
        PluginManagerService::with_manager(talos_plugin::PluginManager::with_state_store(
            settings.read().unwrap().agent.kernel.plugins.clone(),
            talos_plugin::PluginStateStore::new(home.path().join("plugin-state")),
        ));
    let manager =
        Manager::new(settings.clone(), Some(home.path().into())).with_plugin_manager(plugins);
    let manager = manager.with_execution_history(store.clone());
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
    let execution = crate::execution::ExecutionEngine::new(
        talos_types::LOCAL_COMPUTER_ID.into(),
        settings,
        vec![(key, harness)],
    )
    .with_execution_store(store)
    .with_environment(Arc::new(manager));
    let finished = execution.stopped_token();
    let host = Arc::new(ExecutionHost {
        execution,
        resources: None,
        binder: Arc::new(|_| Box::pin(async { Ok(Box::new(()) as Box<dyn Send>) })),
        finished,
        kind: talos_error::SessionOwnerKind::Server,
    });
    (host, provider)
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
    let (host, provider) = execution_host(&home, store.clone(), Some(TEST_AGENT_ID));
    let peer = uuid::Uuid::new_v4().to_string();
    let bind = host.local_resources();
    let initial = context(AgentTurnRef::new("autonomous", ""));
    let reply = host
        .execution
        .automation_typed(initial, &peer, &bind, create_goal())
        .await
        .unwrap();
    let goal = reply.snapshot.goal.as_ref().unwrap();
    assert_eq!(
        crate::agent::automation::next_due_at(&reply.snapshot),
        Some(goal.created_at + talos_types::AUTOMATION_INITIAL_DELAY_SECONDS)
    );
    let service = host.execution.automation_service().unwrap();
    // Exercise an idle settings change and generation reset without
    // deleting the definition or manually scheduling its next Turn.
    let mut changed = context(AgentTurnRef::new("autonomous", ""));
    changed.permission_mode = Some(talos_types::UserPermissionMode::AskForApproval);
    host.execution
        .message_queue_typed(
            changed.clone(),
            &peer,
            &bind,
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
    host.execution
        .clear_session_history(changed.session, Default::default(), &peer)
        .await
        .unwrap();
    assert!(store
        .active_turn_state("autonomous")
        .await
        .unwrap()
        .is_none());
    host.start_automation();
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
        host.execution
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
    let (host, _) = execution_host(&home, journal, None);
    let executor = &host.execution;
    let bind = host.local_resources();
    let store = &executor.automation_service().unwrap().store;
    let entry = crate::runtime::ExecutionManagement::open(&settings, peer.clone())
        .await
        .unwrap()
        .unwrap();
    let client = entry.local_execution_engine();
    let mut goal = context(AgentTurnRef::new("goal", ""));
    goal.session.bound_agent_id = None;
    let mut task = goal.clone();
    task.session.session_id = "loop".into();
    let goal_id = executor
        .automation_typed(goal.clone(), &peer, &bind, create_goal())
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
        .automation_typed(task.clone(), &peer, &bind, create_loop)
        .await
        .unwrap()
        .snapshot
        .loops
        .remove(0)
        .id;
    let held = executor.session_owner().pin("goal").unwrap();
    let paused = client
        .engine
        .automation_typed(
            goal.clone(),
            &client.coordinator_id,
            &client.bind,
            command(Action::Execute(AutomationAction::Goal {
                action: GoalAction::Pause { goal_id },
            })),
        )
        .await
        .unwrap();
    assert_eq!(paused.snapshot.goal.unwrap().status, GoalStatus::Paused);
    assert!(client
        .engine
        .message_queue_typed(
            goal.clone(),
            &client.coordinator_id,
            &client.bind,
            QueueCommand::RefreshBinding,
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::SessionHeld));
    task.model_selection.model_ref.id = "changed".into();
    client
        .engine
        .message_queue_typed(
            task.clone(),
            &client.coordinator_id,
            &client.bind,
            QueueCommand::RefreshBinding,
        )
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
    let held = executor.session_owner().pin("loop").unwrap();
    client
        .engine
        .automation_typed(
            task,
            &client.coordinator_id,
            &client.bind,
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
        .engine
        .start_turn(forbidden, &client.coordinator_id, &client.bind)
        .await
        .is_err());
    drop((held, client, entry, host, lease));
    let reopened = crate::runtime::ExecutionManagement::open(&settings, peer)
        .await
        .unwrap()
        .unwrap();
    let reopened_engine = reopened.local_execution_engine();
    let snapshot = reopened_engine
        .engine
        .automation_typed(
            goal,
            &reopened_engine.coordinator_id,
            &reopened_engine.bind,
            command(Action::Snapshot),
        )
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
    let (host, _) = execution_host(&home, store.clone(), Some(TEST_AGENT_ID));
    let peer = uuid::Uuid::new_v4().to_string();
    let bind = host.local_resources();
    let initial = context(AgentTurnRef::new("patch", ""));
    host.execution
        .automation_typed(initial.clone(), &peer, &bind, create_goal())
        .await
        .unwrap();
    host.execution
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
    host.execution
        .message_queue_typed(
            committed.clone(),
            &peer,
            &bind,
            QueueCommand::RefreshBinding,
        )
        .await
        .unwrap();
    let binding = host.execution.bind_session(committed, &peer).unwrap();

    // A rejected queue command must leave both the gate and the pending dispatch untouched.
    assert!(host
        .execution
        .message_queue_typed(
            initial.clone(),
            &peer,
            &bind,
            QueueCommand::Delete("missing".into()),
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::ResourceNotFound));
    assert!(host.execution.current_queue_binding(&binding));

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
    assert!(host
        .execution
        .message_queue_typed(initial.clone(), &peer, &bind, QueueCommand::RefreshBinding)
        .await
        .unwrap_err()
        .is_code(ErrorCode::InternalError));
    assert!(host.execution.current_queue_binding(&binding));

    // An automation can retain a live binding when the user queue is empty.
    let queued = host.execution.message_queue.list("patch").unwrap();
    let reply = host
        .execution
        .message_queue_typed(
            binding.context().clone(),
            &peer,
            &bind,
            QueueCommand::Delete(queued.messages[0].id.clone()),
        )
        .await
        .unwrap();
    assert!(reply.queue.messages.is_empty());
    assert!(host.execution.current_queue_binding(&binding));
    assert!(host
        .execution
        .message_queue_typed(initial.clone(), &peer, &bind, QueueCommand::RefreshBinding)
        .await
        .unwrap_err()
        .is_code(ErrorCode::InternalError));
    assert!(host.execution.current_queue_binding(&binding));
    let saved = host
        .execution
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
