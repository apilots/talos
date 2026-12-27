//! A disconnected management client must not own any part of the Agent scan.
use super::*;
use crate::computer::Manager;
use crate::plugins::PluginManagerService;
use crate::test_support::turn::{
    context, noop_binder, open_journal, session_owner, FakeMode, FakeProvider, TestAgentFactory,
    TEST_AGENT_ID,
};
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
    crate::test_support::config::configure_model(&mut cfg);
    if let Some((agent_id, session_id)) = agent {
        cfg.agent.agents.push(AgentDefinitionConfig {
            id: agent_id.into(),
            name: "Autonomous Agent".into(),
            enabled: true,
            description: None,
            conversation_session_id: Some(session_id.into()),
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

struct OwnerFixture {
    host: crate::turns::ExecutionAttachment,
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
    cfg: &Config,
) {
    let mut ctx = context(AgentTurnRef::new(id, ""));
    ctx.session.bound_agent_id = agent.map(str::to_owned);
    ctx.model_selection = talos_types::resolve_default_model_selection(&cfg.llm).unwrap();
    let source = talos_types::talos::SessionSource::http();
    let record = talos_store::session::SessionRecord {
        session_kind: if agent.is_some() {
            SessionKind::Primary
        } else {
            SessionKind::Standard
        },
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
    sessions.insert_session_record(&record).await.unwrap();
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
        Arc::new(TestAgentFactory {
            config: settings.clone(),
            store: store.clone(),
            plugins: plugins.clone(),
            provider: provider.clone(),
        }),
        harnesses.clone(),
    )
    .unwrap();
    let manager = Arc::new(
        Manager::new(settings.clone(), Some(home.path().into()))
            .with_plugin_manager(plugins)
            .with_agent_definitions(definitions)
            .with_worktrees(Arc::new(crate::workspace::WorktreeService::new(
                store.clone(),
                home.path().to_owned(),
            ))),
    );
    let data_dir = settings.read().unwrap().talos_paths().data_dir.clone();
    let session_owner = session_owner(&data_dir);
    let session_gate = crate::turns::SessionGate::new(data_dir.join("execution-admission"));
    let host = crate::turns::ExecutionAttachment::default();
    let lifetime = host.attach_host().unwrap();
    let capabilities = crate::turns::ExecutionCapabilities::live(
        crate::turns::JournalCapabilities {
            execution_store: store.clone(),
            config: settings.clone(),
            worktrees: Arc::new(crate::workspace::WorktreeService::new(
                store,
                home.path().to_owned(),
            )),
            session_gate: session_gate.clone(),
            session_owner: session_owner.clone(),
            environment: manager.clone(),
            peer_id: peer.to_owned(),
        },
        harnesses,
        noop_binder(),
        Arc::new(talos_llm_provider::ReloadableLlmProviderRouter::new(
            Arc::new(|_| Err(TalosError::internal("unused test router"))),
        )),
        lifetime,
        host.clone(),
    );
    let storage = Arc::new(
        SqliteStorage::new_with_max_connections(
            &home.path().join("execution.sqlite").to_string_lossy(),
            1,
        )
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
    .unwrap()
    .with_agent_management(agent_store.clone());
    service.set_session_owner(session_owner.clone());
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

fn create_goal() -> AutomationAction {
    AutomationAction::Goal {
        action: GoalAction::Create {
            objective: "inspect".into(),
            token_budget: None,
        },
    }
}

#[tokio::test]
async fn external_start_requires_a_live_scheduler_before_mutation() {
    let home = tempfile::tempdir().unwrap();
    let store = open_journal(home.path()).await;
    let fixture = execution_host(&home, store, None, &uuid::Uuid::new_v4().to_string()).await;
    let settings = fixture._settings.read().unwrap().clone();
    seed_session_record(&fixture.sessions, &fixture.agents, "cli", None, &settings).await;
    let actor =
        crate::Actor::regular("user-1").with_request_origin(talos_auth::RequestOrigin::Remote);
    let missing = fixture
        .service
        .execute_automation(
            &actor,
            talos_types::AutomationRequest {
                session_id: "absent".into(),
                action: create_goal(),
            },
        )
        .await
        .unwrap_err();
    assert!(!missing.is_code(talos_error::ErrorCode::ServiceUnavailable));
    for action in [
        create_goal(),
        AutomationAction::Goal {
            action: GoalAction::Resume {
                goal_id: "absent".into(),
            },
        },
        AutomationAction::Loop {
            action: talos_types::LoopAction::Create {
                prompt: "task".into(),
                schedule: talos_types::LoopSchedule::ModelDecided {},
            },
        },
    ] {
        let result = fixture
            .service
            .execute_automation(
                &actor,
                talos_types::AutomationRequest {
                    session_id: "cli".into(),
                    action,
                },
            )
            .await;
        assert!(result
            .unwrap_err()
            .is_code(talos_error::ErrorCode::ServiceUnavailable));
    }
    let snapshot = fixture
        .service
        .session_automation(&actor, "cli")
        .await
        .unwrap();
    assert!(snapshot.goal.is_none() && snapshot.loops.is_empty());
    fixture.service.start_session_automation().unwrap();
    let result = fixture
        .service
        .execute_automation(
            &actor,
            talos_types::AutomationRequest {
                session_id: "cli".into(),
                action: create_goal(),
            },
        )
        .await
        .unwrap();
    assert!(result.created_object.is_some());
    assert!(fixture.host.has_automation_scheduler());
    drop(fixture.service);
    assert!(fixture.host.stop_token().is_cancelled());
    assert!(!fixture.host.has_automation_scheduler());
    fixture.host.shutdown().await.unwrap();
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
    let settings = fixture._settings.read().unwrap().clone();
    seed_session_record(
        &fixture.sessions,
        &fixture.agents,
        "autonomous",
        Some(TEST_AGENT_ID),
        &settings,
    )
    .await;
    let automation = fixture.service.automation().unwrap().clone();
    // Installing the driver must NOT start the automation scheduler automatically.
    assert!(!automation.has_automation_scheduler());

    let mut initial = context(AgentTurnRef::new("autonomous", ""));
    initial.session.session_kind = SessionKind::Primary;
    initial.model_selection =
        talos_types::resolve_default_model_selection(&fixture._settings.read().unwrap().llm)
            .unwrap();
    let reply = automation
        .execute_action(initial, "user-1", create_goal())
        .await
        .unwrap();
    let goal = reply.snapshot.goal.as_ref().unwrap();
    // Exercise an idle settings change and generation reset without
    // deleting the definition or manually scheduling its next Turn.
    let mut changed = context(AgentTurnRef::new("autonomous", ""));
    changed.session.session_kind = SessionKind::Primary;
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
        .test_execution()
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
    assert!(
        chrono::Utc::now().timestamp()
            >= goal.created_at + talos_types::AUTOMATION_INITIAL_DELAY_SECONDS
    );
    let origin = store
        .turn_automation_origin(&identity)
        .await
        .unwrap()
        .unwrap()
        .origin;
    assert!(matches!(origin, AutomationTurnOrigin::Goal { goal_id, .. } if goal_id == goal.id));
    let (_, _, peer) = automation
        .store
        .binding("autonomous")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        fixture
            .service
            .turns()
            .core
            .durable_state(&saved.session)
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
async fn failed_binding_updates_keep_queued_dispatch_and_automation() {
    use agent_protocol::QueueCommand;
    use talos_types::UserPermissionMode;
    let home = tempfile::tempdir().unwrap();
    let store = open_journal(home.path()).await;
    let peer = uuid::Uuid::new_v4().to_string();
    let fixture = execution_host(&home, store.clone(), Some((TEST_AGENT_ID, "patch")), &peer).await;
    let settings = fixture._settings.read().unwrap().clone();
    seed_session_record(
        &fixture.sessions,
        &fixture.agents,
        "patch",
        Some(TEST_AGENT_ID),
        &settings,
    )
    .await;
    let automation = fixture.service.automation().unwrap().clone();
    let executor = fixture.service.turns();
    let mut initial = context(AgentTurnRef::new("patch", ""));
    initial.session.session_kind = SessionKind::Primary;
    initial.model_selection =
        talos_types::resolve_default_model_selection(&fixture._settings.read().unwrap().llm)
            .unwrap();
    automation
        .execute_action(initial.clone(), "user-1", create_goal())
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
        .test_execution()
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
        .test_execution()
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
