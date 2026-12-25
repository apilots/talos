//! A disconnected management client must not own any part of the Agent scan.
use super::*;
use crate::computer::{ExecutionHost, Manager};
use crate::plugins::PluginManagerService;
use crate::test_support::turn::{
    context, open_journal, run_params, FakeMode, FakeProvider, TEST_AGENT_ID,
};
use crate::turns::create_agent_harness;
use agent_protocol::{AutomationCommand, AutomationCommandAction as Action};
use std::sync::RwLock;
use std::time::Duration;
use talos_config::{AgentDefinitionConfig, Config, TalosPaths, WorkspaceDefinition};
use talos_storage::SqliteStorage;
use talos_store::agent::{AgentStore, SqliteAgentStore};
use talos_store::project::SqliteProjectStore;
use talos_store::session::{SessionStore, SqliteSessionStore};
use talos_types::{AutomationAction, AutomationTurnOrigin, GoalAction};

fn config(home: &std::path::Path, agent: Option<(&str, &str)>) -> Arc<RwLock<Config>> {
    let mut cfg = Config::default()
        .with_runtime_paths(TalosPaths::from_home(home.to_owned()))
        .with_workspace_definition(WorkspaceDefinition::new("workspace-1", "/tmp"));
    if let Some((agent_id, session_id)) = agent {
        cfg.agent.agents.push(AgentDefinitionConfig {
            id: agent_id.into(),
            name: "Autonomous Agent".into(),
            enabled: true,
            description: None,
            conversation_session_id: Some(session_id.into()),
            revision: 1,
            workspace_scope: talos_config::AgentWorkspaceScope::User,
            provider: None,
        });
    }
    Arc::new(RwLock::new(cfg))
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

struct OwnerFactory {
    config: Arc<RwLock<Config>>,
    store: Arc<talos_store::SqliteExecutionStore>,
    plugins: PluginManagerService,
    env: std::collections::BTreeMap<String, String>,
    provider: FakeProvider,
}

impl crate::agents::definitions::RuntimeAgentFactory for OwnerFactory {
    fn config(&self) -> &Arc<RwLock<Config>> {
        &self.config
    }
    fn execution_store(&self) -> &Arc<talos_store::SqliteExecutionStore> {
        &self.store
    }
    fn plugin_manager(&self) -> &PluginManagerService {
        &self.plugins
    }
    fn provider_env(&self) -> &std::collections::BTreeMap<String, String> {
        &self.env
    }
    fn launch_environment(
        &self,
        launch: &talos_config::ExternalAgentLaunchConfig,
    ) -> std::collections::BTreeMap<String, String> {
        launch.env.clone()
    }
    fn prepare(
        &self,
        definition: talos_agent::AgentDefinition,
        _config: &Config,
    ) -> TalosResult<crate::agents::definitions::AgentRuntime> {
        let harness = create_agent_harness(
            definition.provider_kind(),
            Some(&definition.id),
            self.provider.clone(),
            self.store.clone(),
            Default::default(),
        );
        Ok(crate::agents::definitions::AgentRuntime {
            agent_id: definition.id.clone(),
            harness: Some(harness),
            definition: Arc::new(RwLock::new(definition)),
            admission_gate: Arc::new(tokio::sync::RwLock::new(true)),
            retired: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            prepare_config: Arc::new(|_, _| Ok(crate::config::ConfigReloadPlan::new(|| {}))),
        })
    }
    fn prepare_provider(
        &self,
        kind: talos_types::AgentProviderKind,
        _config: &Config,
    ) -> TalosResult<crate::agents::definitions::ProviderRuntime> {
        let harness = create_agent_harness(
            kind,
            None,
            self.provider.clone(),
            self.store.clone(),
            Default::default(),
        );
        Ok(crate::agents::definitions::ProviderRuntime {
            kind,
            harness: Some(harness),
            prepare_config: Arc::new(|_| Ok(crate::config::ConfigReloadPlan::new(|| {}))),
        })
    }
    fn check_provider(
        &self,
        _kind: talos_types::AgentProviderKind,
        _env: &std::collections::BTreeMap<String, String>,
    ) -> Option<talos_types::AgentProviderUnavailableReason> {
        None
    }
    #[cfg(feature = "acp-provisioning")]
    fn start_provisioning(&self, _tasks: &talos_guard_task::GuardTasks) {}
}

struct OwnerFixture {
    host: Arc<ExecutionHost>,
    provider: FakeProvider,
    service: crate::TalosService,
    sessions: Arc<SqliteSessionStore>,
    agents: Arc<SqliteAgentStore>,
    _settings: Arc<RwLock<Config>>,
}

async fn seed_session_record(
    sessions: &SqliteSessionStore,
    agents: &SqliteAgentStore,
    id: &str,
    agent: Option<&str>,
) {
    let mut ctx = context(AgentTurnRef::new(id, ""));
    ctx.session.bound_agent_id = agent.map(str::to_owned);
    let source = talos_types::talos::SessionSource::http();
    let record = talos_store::session::SessionRecord {
        session_kind: talos_types::SessionKind::Standard,
        id: id.into(),
        provider_kind: ctx.session.provider_kind,
        bound_agent_id: ctx.session.bound_agent_id.clone(),
        tree_root_session_id: None,
        workspace_id: ctx.session.workspace.workspace_id.clone(),
        title: talos_types::DEFAULT_SESSION_TITLE.into(),
        user_id: ctx.session.workspace.user_id.clone(),
        source_type: source.source_type,
        source_provider: source.source_provider,
        environment: source.environment,
        created_at: 1,
        last_activity: 1,
        message_count: 0,
        latest_turn_seq: 0,
        usage: Default::default(),
        conf: talos_types::SessionConfigOverridePolicy::single_model_selection_conf(
            &ctx.model_selection,
        ),
        project_id: None,
        current_directory: None,
        pinned: false,
    };
    sessions.insert_session_record(&record).await.unwrap();
    if let Some(agent_id) = agent {
        agents
            .save_binding(
                &talos_types::AgentRef {
                    node_id: talos_types::LOCAL_COMPUTER_ID.into(),
                    agent_id: agent_id.into(),
                },
                &agent_protocol::AgentDefinitionObservation {
                    agent_id: agent_id.into(),
                    name: "Autonomous Agent".into(),
                    enabled: true,
                    provider_kind: talos_types::AgentProviderKind::Kernel,
                    provider_available: true,
                    definition_revision: 1,
                    system: false,
                    conversation_session_id: Some(id.into()),
                },
            )
            .await
            .unwrap();
    }
}

async fn execution_host(
    home: &tempfile::TempDir,
    store: Arc<talos_store::SqliteExecutionStore>,
    agent: Option<(&str, &str)>,
    peer: &str,
) -> OwnerFixture {
    let settings = config(home.path(), agent);
    let plugins =
        PluginManagerService::with_manager(talos_plugin::PluginManager::with_state_store(
            settings.read().unwrap().agent.kernel.plugins.clone(),
            talos_plugin::PluginStateStore::new(home.path().join("plugin-state")),
        ));
    let provider = FakeProvider::new(FakeMode::Release);
    let provider = provider
        .clone()
        .with_capabilities(agent_protocol::AgentCapabilities {
            rich_input: vec![agent_protocol::AgentUserContentKind::SkillSelection],
            ..talos_agent::AgentProvider::capabilities(&provider).clone()
        });
    let harnesses = crate::agents::InstanceHarnesses::default();
    let definitions = crate::agents::definitions::AgentDefinitions::new(
        Arc::new(OwnerFactory {
            config: settings.clone(),
            store: store.clone(),
            plugins: plugins.clone(),
            env: Default::default(),
            provider: provider.clone(),
        }),
        harnesses.clone(),
    )
    .unwrap();
    let manager = Arc::new(
        Manager::new(settings.clone(), Some(home.path().into()))
            .with_plugin_manager(plugins)
            .with_execution_history(store.clone())
            .with_agent_definitions(definitions)
            .with_worktrees(Arc::new(crate::workspace::WorktreeService::new(
                store.clone(),
                home.path().to_owned(),
            ))),
    );
    let data_dir = settings.read().unwrap().talos_paths().data_dir.clone();
    let session_gate = crate::turns::SessionGate::new(data_dir.join("execution-admission"));
    let binder: crate::turns::LocalResourceBinder =
        Arc::new(|_| Box::pin(async { Ok(Box::new(()) as Box<dyn Send>) }));
    let host = Arc::new(ExecutionHost {
        attached: std::sync::atomic::AtomicBool::new(true),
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
        scheduler_stop: tokio_util::sync::CancellationToken::new(),
        scheduler: std::sync::Mutex::new(None),
    });
    let attachment = crate::turns::ExecutionAttachment::default();
    let host_port: Arc<dyn crate::turns::LocalExecutionPort> = host.clone();
    attachment.attach_host(&host_port).unwrap();
    let capabilities = crate::turns::ExecutionCapabilities::live(
        crate::turns::JournalCapabilities {
            execution_store: store.clone(),
            config: settings.clone(),
            worktrees: Arc::new(crate::workspace::WorktreeService::new(
                store,
                home.path().to_owned(),
            )),
            session_gate,
            session_owner: host.session_owner(),
            environment: manager.clone(),
            peer_id: peer.to_owned(),
        },
        harnesses,
        binder,
        crate::computer::runtime::model_router(
            settings.clone(),
            crate::computer::runtime::test_llm_provider_factory(),
        ),
        host.finished.clone(),
        host.clone(),
        attachment,
    );
    let storage = Arc::new(
        SqliteStorage::new_with_max_connections(":memory:", 1)
            .await
            .unwrap(),
    );
    crate::test_support::run_test_migrations(storage.pool()).await;
    let session_store = Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap());
    let project_store = Arc::new(SqliteProjectStore::new(storage.clone()).await.unwrap());
    let agent_store = Arc::new(SqliteAgentStore::new(storage.clone()));
    let node_store = Arc::new(talos_store::node::SqliteNodeStore::new(&storage));
    talos_store::node::NodeStore::upsert_local(
        node_store.as_ref(),
        talos_types::NodeStatus::Enabled,
        1,
    )
    .await
    .unwrap();
    let events = Arc::new(crate::TimelineEventService::new(session_store.clone()));
    let auth = Arc::new(crate::test_support::service_fixture::TestAuthService);
    let service = crate::TalosService::with_execution_capabilities(
        crate::NodeAccess::local(node_store, Default::default()),
        session_store.clone(),
        project_store,
        events,
        settings.read().unwrap().clone(),
        auth.clone(),
        auth,
        capabilities,
    )
    .with_agent_management(agent_store.clone());
    service.set_session_owner(host.session_owner());
    service
        .install_session_automation(session_store.automation_store())
        .unwrap();
    OwnerFixture {
        host,
        provider,
        service,
        sessions: session_store,
        agents: agent_store,
        _settings: settings,
    }
}

async fn management_service(
    entry: &crate::computer::ExecutionManagement,
    sessions: Arc<SqliteSessionStore>,
    agents: Arc<SqliteAgentStore>,
    settings: &Config,
) -> Arc<SessionAutomationService> {
    let storage = Arc::new(
        SqliteStorage::new_with_max_connections(":memory:", 1)
            .await
            .unwrap(),
    );
    crate::test_support::run_test_migrations(storage.pool()).await;
    let project_store = Arc::new(SqliteProjectStore::new(storage.clone()).await.unwrap());
    let node_store = Arc::new(talos_store::node::SqliteNodeStore::new(&storage));
    talos_store::node::NodeStore::upsert_local(
        node_store.as_ref(),
        talos_types::NodeStatus::Enabled,
        1,
    )
    .await
    .unwrap();
    let capabilities = entry.execution_capabilities();
    let events = Arc::new(crate::TimelineEventService::new(sessions.clone()));
    let auth = Arc::new(crate::test_support::service_fixture::TestAuthService);
    let service = crate::TalosService::with_execution_capabilities(
        crate::NodeAccess::local(node_store, Default::default()),
        sessions,
        project_store,
        events,
        settings.clone(),
        auth.clone(),
        auth,
        capabilities,
    )
    .with_agent_management(agents);
    service.set_session_owner(entry.session_owner());
    service.automation().unwrap().clone()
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
    let fixture = execution_host(
        &home,
        store.clone(),
        Some((TEST_AGENT_ID, "autonomous")),
        &peer,
    )
    .await;
    seed_session_record(
        &fixture.sessions,
        &fixture.agents,
        "autonomous",
        Some(TEST_AGENT_ID),
    )
    .await;
    let automation = fixture.service.automation().unwrap().clone();
    // Installing the driver must NOT start the automation scheduler automatically.
    assert!(fixture.host.scheduler.lock().unwrap().is_none());

    let initial = context(AgentTurnRef::new("autonomous", ""));
    let reply = automation
        .automation_command(initial, create_goal())
        .await
        .unwrap();
    let goal = reply.snapshot.goal.as_ref().unwrap();
    assert_eq!(
        crate::automation::next_due_at(&reply.snapshot),
        Some(goal.created_at + talos_types::AUTOMATION_INITIAL_DELAY_SECONDS)
    );
    // Exercise an idle settings change and generation reset without
    // deleting the definition or manually scheduling its next Turn.
    let mut changed = context(AgentTurnRef::new("autonomous", ""));
    changed.permission_mode = Some(talos_types::UserPermissionMode::AskForApproval);
    let record = fixture
        .sessions
        .load_hydrated_session("autonomous")
        .await
        .unwrap()
        .unwrap();
    let mut patched = record.clone();
    patched.conf.user_permission_mode = changed.permission_mode;
    automation.refresh_session_binding(&patched).await.unwrap();
    let saved = automation
        .store
        .binding("autonomous")
        .await
        .unwrap()
        .unwrap()
        .1;
    assert_eq!(saved.permission_mode, changed.permission_mode);
    fixture
        .service
        .turns()
        .maintain_session(
            changed.session,
            Default::default(),
            crate::turns::SessionMaintenance::Clear,
            Some(Box::pin({
                let automation = automation.clone();
                async move { automation.settle_if_bound("autonomous").await }
            })),
        )
        .await
        .unwrap();
    automation.forget_session_dispatch("autonomous");
    assert!(store
        .active_turn_state("autonomous")
        .await
        .unwrap()
        .is_none());
    fixture.service.start_session_automation().unwrap();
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
    let (_, _, registered, peer) = automation
        .store
        .binding("autonomous")
        .await
        .unwrap()
        .unwrap();
    assert!(!registered);
    assert_eq!(
        fixture
            .service
            .turns()
            .core
            .durable_state(&context(identity.clone()).session)
            .await
            .unwrap()
            .coordinator_id,
        Some(peer)
    );
    fixture.provider.release.notify_one();
    wait_until(|| async { store.settlement(&identity).await.unwrap().is_some() }).await;
    wait_until(|| async {
        automation
            .store
            .pending_settlements(Some("autonomous"))
            .await
            .unwrap()
            .is_empty()
    })
    .await;
    fixture.host.shutdown().await.unwrap();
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
    let settings = config(home.path(), None).read().unwrap().clone();
    let peer = uuid::Uuid::new_v4().to_string();
    let (lease, journal) = crate::computer::ExecutionStartup::personal(&settings)
        .await
        .unwrap()
        .initialize()
        .await
        .unwrap();
    let fixture = execution_host(&home, journal, None, &peer).await;
    seed_session_record(&fixture.sessions, &fixture.agents, "goal", None).await;
    seed_session_record(&fixture.sessions, &fixture.agents, "loop", None).await;
    let automation = fixture.service.automation().unwrap().clone();
    let store = &automation.store;
    let entry = crate::computer::ExecutionManagement::open(&settings, peer.clone())
        .await
        .unwrap()
        .unwrap();
    let client = management_service(
        &entry,
        fixture.sessions.clone(),
        fixture.agents.clone(),
        &settings,
    )
    .await;
    let mut goal = context(AgentTurnRef::new("goal", ""));
    goal.session.bound_agent_id = None;
    let mut task = goal.clone();
    task.session.session_id = "loop".into();
    let goal_id = automation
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
    let loop_id = automation
        .automation_command(task.clone(), create_loop)
        .await
        .unwrap()
        .snapshot
        .loops
        .remove(0)
        .id;
    let held = fixture.service.turns().pin_session("goal").unwrap();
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
        .turns
        .message_queue_command(goal.clone(), QueueCommand::RefreshBinding)
        .await
        .unwrap_err()
        .is_code(ErrorCode::SessionHeld));
    task.model_selection.model_ref.id = "changed".into();
    let loop_record = fixture
        .sessions
        .load_hydrated_session("loop")
        .await
        .unwrap()
        .unwrap();
    let mut loop_patched = loop_record.clone();
    loop_patched.conf.model_selection = Some(task.model_selection.clone());
    client.refresh_session_binding(&loop_patched).await.unwrap();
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
    let held = fixture.service.turns().pin_session("loop").unwrap();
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
        .turns
        .start(AgentTurnRef::new("goal", "forbidden"), async {
            Ok(forbidden)
        })
        .await
        .is_err());
    fixture.host.shutdown().await.unwrap();
    drop((held, client, entry, fixture, lease));
    let reopened = crate::computer::ExecutionManagement::open(&settings, peer)
        .await
        .unwrap()
        .unwrap();
    let storage = Arc::new(
        SqliteStorage::new_with_max_connections(":memory:", 1)
            .await
            .unwrap(),
    );
    crate::test_support::run_test_migrations(storage.pool()).await;
    let reopened_sessions = Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap());
    let reopened_agents = Arc::new(SqliteAgentStore::new(storage));
    let reopened_client =
        management_service(&reopened, reopened_sessions, reopened_agents, &settings).await;
    let snapshot = reopened_client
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
    let fixture = execution_host(&home, store.clone(), Some((TEST_AGENT_ID, "patch")), &peer).await;
    seed_session_record(
        &fixture.sessions,
        &fixture.agents,
        "patch",
        Some(TEST_AGENT_ID),
    )
    .await;
    let automation = fixture.service.automation().unwrap().clone();
    let executor = fixture.service.turns();
    let initial = context(AgentTurnRef::new("patch", ""));
    automation
        .automation_command(initial.clone(), create_goal())
        .await
        .unwrap();
    executor
        .queue
        .messages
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
    let record = fixture
        .sessions
        .load_hydrated_session("patch")
        .await
        .unwrap()
        .unwrap();
    let mut patched = record.clone();
    patched.conf.user_permission_mode = Some(winner);
    automation.refresh_session_binding(&patched).await.unwrap();
    let binding = executor.core.bind_session(committed, &peer).unwrap();

    // A rejected queue command must leave both the gate and the pending dispatch untouched.
    assert!(executor
        .message_queue_command(initial.clone(), QueueCommand::Delete("missing".into()))
        .await
        .unwrap_err()
        .is_code(ErrorCode::ResourceNotFound));
    assert!(executor.core.current_queue_binding(&binding));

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
    assert!(automation
        .refresh_session_binding(&record)
        .await
        .unwrap_err()
        .is_code(ErrorCode::InternalError));
    assert!(executor.core.current_queue_binding(&binding));

    // An automation can retain a live binding when the user queue is empty.
    let queued = executor.queue.messages.list("patch").unwrap();
    let reply = executor
        .message_queue_command(
            binding.context().clone(),
            QueueCommand::Delete(queued.messages[0].id.clone()),
        )
        .await
        .unwrap();
    assert!(reply.queue.messages.is_empty());
    assert!(executor.core.current_queue_binding(&binding));
    assert!(automation
        .refresh_session_binding(&record)
        .await
        .unwrap_err()
        .is_code(ErrorCode::InternalError));
    assert!(executor.core.current_queue_binding(&binding));
    let saved = automation.store.binding("patch").await.unwrap().unwrap().1;
    assert_eq!(saved.permission_mode, Some(winner));
    fixture.host.shutdown().await.unwrap();
}
