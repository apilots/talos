use super::*;
use crate::agents::definitions::{
    AgentDefinitions, AgentRuntime, ProviderRuntime, RuntimeAgentFactory,
};
use crate::computer::{ExecutionHost, Manager};
use crate::config::ConfigReloadPlan;
use crate::plugins::PluginManagerService;
use crate::test_support::turn::{context, open_journal, FakeMode, FakeProvider, TEST_AGENT_ID};
use crate::turns::{create_agent_harness, LocalResourceBinder};
use agent_protocol::{
    AgentCapabilities, AgentDefinitionUpdateParams, AgentUserContentKind, AutomationCommand,
    AutomationCommandAction as Action, EnvironmentContext, NodeEnvironment,
};
use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;
use std::sync::RwLock;
use std::time::Duration;
use talos_agent::{AgentDefinition, AgentProvider};
use talos_config::{
    AgentDefinitionConfig, AgentWorkspaceScope, Config, ExternalAgentLaunchConfig, TalosPaths,
    WorkspaceDefinition,
};
use talos_storage::{SqliteStorage, Storage};
use talos_store::agent::{AgentStore, SqliteAgentStore};
use talos_store::project::SqliteProjectStore;
use talos_store::session::{SessionRecord, SessionStore, SqliteSessionStore};
use talos_types::{
    AgentProviderKind, AgentProviderUnavailableReason, AgentRef, AutomationAction, GoalStatus,
    LoopAction, LoopSchedule, SessionGoal, SessionKind, LOCAL_COMPUTER_ID,
};
use tokio::sync::Notify;

struct TestAgentFactory {
    config: Arc<RwLock<Config>>,
    store: Arc<talos_store::SqliteExecutionStore>,
    plugins: PluginManagerService,
    env: BTreeMap<String, String>,
    provider: FakeProvider,
}

impl RuntimeAgentFactory for TestAgentFactory {
    fn config(&self) -> &Arc<RwLock<Config>> {
        &self.config
    }
    fn execution_store(&self) -> &Arc<talos_store::SqliteExecutionStore> {
        &self.store
    }
    fn plugin_manager(&self) -> &PluginManagerService {
        &self.plugins
    }
    fn provider_env(&self) -> &BTreeMap<String, String> {
        &self.env
    }
    fn launch_environment(&self, launch: &ExternalAgentLaunchConfig) -> BTreeMap<String, String> {
        launch.env.clone()
    }
    fn prepare(&self, definition: AgentDefinition, _config: &Config) -> TalosResult<AgentRuntime> {
        let harness = create_agent_harness(
            definition.provider_kind(),
            Some(&definition.id),
            self.provider.clone(),
            self.store.clone(),
            Default::default(),
        );
        Ok(AgentRuntime {
            agent_id: definition.id.clone(),
            harness: Some(harness),
            definition: Arc::new(RwLock::new(definition)),
            admission_gate: Arc::new(tokio::sync::RwLock::new(true)),
            retired: Arc::new(AtomicBool::new(false)),
            prepare_config: Arc::new(|_, _| Ok(ConfigReloadPlan::new(|| {}))),
        })
    }
    fn prepare_provider(
        &self,
        kind: AgentProviderKind,
        _config: &Config,
    ) -> TalosResult<ProviderRuntime> {
        let harness = create_agent_harness(
            kind,
            None,
            self.provider.clone(),
            self.store.clone(),
            Default::default(),
        );
        Ok(ProviderRuntime {
            kind,
            harness: Some(harness),
            prepare_config: Arc::new(|_| Ok(ConfigReloadPlan::new(|| {}))),
        })
    }
    fn check_provider(
        &self,
        _kind: AgentProviderKind,
        _env: &BTreeMap<String, String>,
    ) -> Option<AgentProviderUnavailableReason> {
        None
    }
    #[cfg(feature = "acp-provisioning")]
    fn start_provisioning(&self, _tasks: &talos_guard_task::GuardTasks) {}
}

struct BlockingSkills {
    entered: Arc<Notify>,
    release: Arc<Notify>,
}

impl AutomationSkillResolver for BlockingSkills {
    fn resolve<'a>(
        &'a self,
        _session: &'a AgentContext,
        mode: AutomationMode,
    ) -> futures_util::future::BoxFuture<'a, TalosResult<SkillSelector>> {
        Box::pin(async move {
            self.entered.notify_waiters();
            self.release.notified().await;
            Ok(SkillSelector::selection(
                mode.skill_name(),
                format!("/tmp/skills/{}/SKILL.md", mode.skill_name()),
            ))
        })
    }
}

struct FastSkills;

impl AutomationSkillResolver for FastSkills {
    fn resolve<'a>(
        &'a self,
        _session: &'a AgentContext,
        mode: AutomationMode,
    ) -> futures_util::future::BoxFuture<'a, TalosResult<SkillSelector>> {
        Box::pin(async move {
            Ok(SkillSelector::selection(
                mode.skill_name(),
                format!("/tmp/skills/{}/SKILL.md", mode.skill_name()),
            ))
        })
    }
}

struct HostFixture {
    host: Arc<ExecutionHost>,
    provider: FakeProvider,
    service: crate::TalosService,
    manager: Arc<Manager>,
    store: Arc<talos_store::SqliteExecutionStore>,
    storage: Arc<SqliteStorage>,
    sessions: Arc<SqliteSessionStore>,
    agents: Arc<SqliteAgentStore>,
    binder: LocalResourceBinder,
}

impl HostFixture {
    async fn open(
        home: &std::path::Path,
        db_path: &std::path::Path,
        mode: FakeMode,
        agents_cfg: &[(&str, &str, bool)],
    ) -> Self {
        let mut cfg = Config::default()
            .with_runtime_paths(TalosPaths::from_home(home.to_owned()))
            .with_workspace_definition(WorkspaceDefinition::new("workspace-1", "/tmp"));
        cfg.apply_derived_paths();
        for (agent_id, session_id, enabled) in agents_cfg {
            cfg.agent.agents.push(AgentDefinitionConfig {
                id: (*agent_id).into(),
                name: format!("Agent {agent_id}"),
                enabled: *enabled,
                description: None,
                conversation_session_id: Some((*session_id).into()),
                revision: 1,
                workspace_scope: AgentWorkspaceScope::User,
                provider: None,
            });
        }
        std::fs::create_dir_all(cfg.source_path().parent().unwrap()).unwrap();
        let mut persisted = serde_json::to_value(&cfg).unwrap();
        persisted["logging"].as_object_mut().unwrap().remove("file");
        persisted["storage"]
            .as_object_mut()
            .unwrap()
            .remove("connection_string");
        std::fs::write(cfg.source_path(), serde_json::to_vec(&persisted).unwrap()).unwrap();
        let cfg = cfg.reload().unwrap();
        let settings = Arc::new(RwLock::new(cfg));
        let store = open_journal(home).await;
        let plugins =
            PluginManagerService::with_manager(talos_plugin::PluginManager::with_state_store(
                settings.read().unwrap().agent.kernel.plugins.clone(),
                talos_plugin::PluginStateStore::new(home.join("plugin-state")),
            ));
        let provider = FakeProvider::new(mode);
        let provider = provider.clone().with_capabilities(AgentCapabilities {
            rich_input: vec![AgentUserContentKind::SkillSelection],
            ..AgentProvider::capabilities(&provider).clone()
        });
        let harnesses = crate::agents::InstanceHarnesses::default();
        let definitions = AgentDefinitions::new(
            Arc::new(TestAgentFactory {
                config: settings.clone(),
                store: store.clone(),
                plugins: plugins.clone(),
                env: BTreeMap::new(),
                provider: provider.clone(),
            }),
            harnesses.clone(),
        )
        .unwrap();
        let manager = Arc::new(
            Manager::new(settings.clone(), Some(home.into()))
                .with_plugin_manager(plugins)
                .with_execution_history(store.clone())
                .with_agent_definitions(definitions)
                .with_worktrees(Arc::new(crate::workspace::WorktreeService::new(
                    store.clone(),
                    home.to_owned(),
                ))),
        );
        let data_dir = settings.read().unwrap().talos_paths().data_dir.clone();
        let session_gate = crate::turns::SessionGate::new(data_dir.join("execution-admission"));
        let binder: LocalResourceBinder =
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
        let peer = uuid::Uuid::new_v4().to_string();
        let attachment = crate::turns::ExecutionAttachment::default();
        let host_port: Arc<dyn crate::turns::LocalExecutionPort> = host.clone();
        attachment.attach_host(&host_port).unwrap();
        let capabilities = crate::turns::ExecutionCapabilities::live(
            crate::turns::JournalCapabilities {
                execution_store: store.clone(),
                config: settings.clone(),
                worktrees: Arc::new(crate::workspace::WorktreeService::new(
                    store.clone(),
                    home.to_owned(),
                )),
                session_gate,
                session_owner: host.session_owner(),
                environment: manager.clone(),
                peer_id: peer,
            },
            harnesses,
            binder.clone(),
            host.finished.clone(),
            host.clone(),
            attachment,
        );
        let storage = Arc::new(
            SqliteStorage::new_with_max_connections(&db_path.to_string_lossy(), 1)
                .await
                .unwrap(),
        );
        crate::test_support::run_test_migrations(storage.pool()).await;
        let sessions = Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap());
        let project_store = Arc::new(SqliteProjectStore::new(storage.clone()).await.unwrap());
        let agents = Arc::new(SqliteAgentStore::new(storage.clone()));
        let node_store = Arc::new(talos_store::node::SqliteNodeStore::new(&storage));
        talos_store::node::NodeStore::upsert_local(
            node_store.as_ref(),
            talos_types::NodeStatus::Enabled,
            1,
        )
        .await
        .unwrap();
        let events = Arc::new(crate::TimelineEventService::new(sessions.clone()));
        let auth = Arc::new(crate::test_support::service_fixture::TestAuthService);
        let service = crate::TalosService::with_execution_capabilities(
            crate::NodeAccess::local(node_store, Default::default()),
            sessions.clone(),
            project_store,
            events,
            settings.read().unwrap().clone(),
            auth.clone(),
            auth,
            capabilities,
        )
        .with_agent_management(agents.clone());
        service.set_session_owner(host.session_owner());
        service
            .install_session_automation(sessions.automation_store())
            .unwrap();
        service
            .automation()
            .unwrap()
            .set_skill_resolver(Arc::new(FastSkills));
        Self {
            host,
            provider,
            service,
            manager,
            store,
            storage,
            sessions,
            agents,
            binder,
        }
    }

    async fn seed_session(
        &self,
        session_id: &str,
        user_id: &str,
        agent_id: Option<&str>,
    ) -> AgentContext {
        let mut ctx = context(AgentTurnRef::new(session_id, ""));
        ctx.session.bound_agent_id = agent_id.map(str::to_owned);
        ctx.session.workspace.user_id = user_id.to_owned();
        let source = talos_types::talos::SessionSource::http();
        let record = SessionRecord {
            session_kind: SessionKind::Standard,
            id: session_id.into(),
            provider_kind: ctx.session.provider_kind,
            bound_agent_id: ctx.session.bound_agent_id.clone(),
            tree_root_session_id: None,
            workspace_id: ctx.session.workspace.workspace_id.clone(),
            title: talos_types::DEFAULT_SESSION_TITLE.into(),
            user_id: user_id.to_owned(),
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
        self.sessions.insert_session_record(&record).await.unwrap();
        if let Some(agent_id) = agent_id {
            self.agents
                .save_binding(
                    &AgentRef {
                        node_id: LOCAL_COMPUTER_ID.into(),
                        agent_id: agent_id.into(),
                    },
                    &agent_protocol::AgentDefinitionObservation {
                        agent_id: agent_id.into(),
                        name: format!("Agent {agent_id}"),
                        enabled: true,
                        provider_kind: AgentProviderKind::Kernel,
                        provider_available: true,
                        definition_revision: 1,
                        system: false,
                        conversation_session_id: Some(session_id.into()),
                    },
                )
                .await
                .unwrap();
        }
        ctx
    }

    async fn started_turn_count(&self, session_id: &str) -> usize {
        let Some(session) = self.store.session_scope(session_id).await.unwrap() else {
            return 0;
        };
        self.store
            .read_events(agent_protocol::AgentSessionEventsParams {
                session,
                after_cursor: None,
                limit: 100,
            })
            .await
            .unwrap()
            .events
            .iter()
            .filter(|event| matches!(event.event.payload, AgentEventPayload::TurnStarted(_)))
            .count()
    }
}

fn due_goal(id: &str, session_id: &str, now: i64) -> SessionGoal {
    SessionGoal {
        id: id.into(),
        session_id: session_id.into(),
        objective: "verify continuity".into(),
        status: GoalStatus::Active,
        objective_revision: 1,
        token_budget: None,
        tokens_used: 0,
        latest_turn_id: None,
        completion_evidence: None,
        pause_reason: None,
        reason: None,
        created_at: now - talos_types::AUTOMATION_INITIAL_DELAY_SECONDS - 5,
        updated_at: now - talos_types::AUTOMATION_INITIAL_DELAY_SECONDS - 5,
    }
}

#[tokio::test]
async fn ordinary_and_dedicated_sessions_survive_restart_duplicate_scans_and_busy_primary() {
    let home = tempfile::tempdir().unwrap();
    let db_path = home.path().join("product.sqlite");
    let now = chrono::Utc::now().timestamp();

    let first = HostFixture::open(
        home.path(),
        &db_path,
        FakeMode::Release,
        &[(TEST_AGENT_ID, "dedicated", true)],
    )
    .await;
    let ordinary_ctx = first.seed_session("ordinary", "user-1", None).await;
    let dedicated_ctx = first
        .seed_session("dedicated", "user-1", Some(TEST_AGENT_ID))
        .await;
    let peer = first.service.turns().core.peer_id().unwrap();
    let automation = first.service.automation().unwrap().clone();

    automation
        .store
        .register_session("user-1", &ordinary_ctx, false, &peer)
        .await
        .unwrap();
    automation
        .store
        .create_goal(&due_goal("g-ord", "ordinary", now), None)
        .await
        .unwrap();

    automation
        .store
        .register_session("user-1", &dedicated_ctx, false, &peer)
        .await
        .unwrap();
    automation
        .automation_command(
            dedicated_ctx.clone(),
            AutomationCommand {
                owner: "user-1".into(),
                action: Action::Execute(AutomationAction::Loop {
                    action: LoopAction::Create {
                        prompt: "check".into(),
                        schedule: LoopSchedule::FixedInterval { minutes: 1 },
                    },
                }),
            },
        )
        .await
        .unwrap();
    let mut dedicated_loop = automation
        .store
        .snapshot("dedicated")
        .await
        .unwrap()
        .loops
        .remove(0);
    let orig_loop = dedicated_loop.clone();
    dedicated_loop.next_due_at = Some(now - 5);
    automation
        .store
        .replace_loop(&orig_loop, &dedicated_loop)
        .await
        .unwrap();

    first.host.shutdown().await.unwrap();
    drop(first);

    // Reopen on a restarted host sharing the same execution + product storage.
    let restarted = HostFixture::open(
        home.path(),
        &db_path,
        FakeMode::Release,
        &[(TEST_AGENT_ID, "dedicated", true)],
    )
    .await;
    let restarted_auto = restarted.service.automation().unwrap().clone();

    // Busy primary (an external host lock or in-flight primary) rejects scheduled dispatch
    // with SessionHeld without creating duplicates.
    let other_owner = talos_run_control::SessionOwner::new(
        home.path().join("data").join("session-locks"),
        talos_error::SessionOwnerKind::Server,
    );
    let held_ord = other_owner.pin("ordinary").unwrap();
    let held_ded = other_owner.pin("dedicated").unwrap();
    let err_ord = restarted_auto
        .scan_session("ordinary", &restarted.binder, now)
        .await
        .unwrap_err();
    let err_ded = restarted_auto
        .scan_session("dedicated", &restarted.binder, now)
        .await
        .unwrap_err();
    assert!(err_ord.is_code(ErrorCode::SessionHeld));
    assert!(err_ded.is_code(ErrorCode::SessionHeld));
    assert_eq!(restarted.started_turn_count("ordinary").await, 0);
    assert_eq!(restarted.started_turn_count("dedicated").await, 0);
    drop((held_ord, held_ded, other_owner));

    // Repeated scan ticks trigger exactly one Turn per due session and never create a second dedicated primary.
    restarted_auto
        .scan_automation_at(&restarted.binder, now)
        .await
        .unwrap();
    restarted_auto
        .scan_automation_at(&restarted.binder, now + 1)
        .await
        .unwrap();
    restarted_auto
        .scan_session("ordinary", &restarted.binder, now + 2)
        .await
        .unwrap();
    restarted_auto
        .scan_session("dedicated", &restarted.binder, now + 2)
        .await
        .unwrap();

    assert_eq!(restarted.started_turn_count("ordinary").await, 1);
    assert_eq!(restarted.started_turn_count("dedicated").await, 1);
    assert_eq!(
        restarted
            .sessions
            .find_agent_conversation("dedicated")
            .await
            .unwrap(),
        Some((TEST_AGENT_ID.to_owned(), false))
    );
    let session_count: i64 = restarted
        .storage
        .query(
            "SELECT COUNT(*) AS cnt FROM sessions WHERE settings IS NOT NULL",
            &[],
        )
        .await
        .unwrap()[0]
        .get_i64("cnt")
        .unwrap();
    assert_eq!(session_count, 2);
    let agent_rows: i64 = restarted
        .storage
        .query(
            "SELECT COUNT(*) AS cnt FROM agents WHERE agent_id = ? AND retired = 0",
            &[TEST_AGENT_ID],
        )
        .await
        .unwrap()[0]
        .get_i64("cnt")
        .unwrap();
    assert_eq!(agent_rows, 1);

    restarted.provider.release.notify_waiters();
    restarted.host.shutdown().await.unwrap();
}

#[tokio::test]
async fn reauthorization_rejects_revoked_access_and_missing_bindings_explicitly() {
    let home = tempfile::tempdir().unwrap();
    let db_path = home.path().join("product.sqlite");
    let now = chrono::Utc::now().timestamp();
    let fixture = HostFixture::open(
        home.path(),
        &db_path,
        FakeMode::Release,
        &[
            (TEST_AGENT_ID, "dedicated", true),
            ("retired-agent", "dedicated-retired", true),
        ],
    )
    .await;
    let dedicated_ctx = fixture
        .seed_session("dedicated", "user-1", Some(TEST_AGENT_ID))
        .await;
    let retired_ctx = fixture
        .seed_session("dedicated-retired", "user-1", Some("retired-agent"))
        .await;
    let ordinary_ctx = fixture.seed_session("ordinary", "user-1", None).await;
    let foreign_ctx = fixture.seed_session("foreign", "user-1", None).await;
    let peer = fixture.service.turns().core.peer_id().unwrap();
    let automation = fixture.service.automation().unwrap().clone();

    for (gid, sid, ctx) in [
        ("g-ded", "dedicated", &dedicated_ctx),
        ("g-ret", "dedicated-retired", &retired_ctx),
        ("g-ord", "ordinary", &ordinary_ctx),
        ("g-for", "foreign", &foreign_ctx),
    ] {
        automation
            .store
            .register_session("user-1", ctx, false, &peer)
            .await
            .unwrap();
        automation
            .store
            .create_goal(&due_goal(gid, sid, now), None)
            .await
            .unwrap();
    }

    // 1a. Disabled Agent fails explicitly without fallback or creating a second dedicated primary.
    let env_ctx = EnvironmentContext {
        user_id: "user-1".into(),
        username: None,
        workspace_id: Some("workspace-1".into()),
    };
    let current = fixture
        .manager
        .read_agent_definition(
            env_ctx.clone(),
            agent_protocol::AgentDefinitionReadParams {
                agent_id: TEST_AGENT_ID.into(),
            },
        )
        .await
        .unwrap();
    let _disabled = fixture
        .manager
        .update_agent_definition(
            env_ctx,
            AgentDefinitionUpdateParams {
                agent_id: TEST_AGENT_ID.into(),
                expected_definition_revision: current.definition_revision,
                name: current.name,
                enabled: false,
                description: String::new(),
            },
        )
        .await
        .unwrap();
    let err = automation
        .scan_session("dedicated", &fixture.binder, now)
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::Conflict));
    assert_eq!(fixture.started_turn_count("dedicated").await, 0);

    // 1b. Retired Agent (still enabled in config, retired in AgentStore) fails explicitly
    // without creating a second primary.
    fixture
        .agents
        .retire_definition(&AgentRef {
            node_id: LOCAL_COMPUTER_ID.into(),
            agent_id: "retired-agent".into(),
        })
        .await
        .unwrap();
    let err = automation
        .scan_session("dedicated-retired", &fixture.binder, now)
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::Conflict));
    assert_eq!(fixture.started_turn_count("dedicated-retired").await, 0);

    // 2. Deleted Session fails explicitly.
    assert!(fixture
        .sessions
        .delete_session_record("ordinary")
        .await
        .unwrap());
    let err = automation
        .scan_session("ordinary", &fixture.binder, now)
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::SessionNotFound));
    assert_eq!(fixture.started_turn_count("ordinary").await, 0);

    // 3. Foreign Session owner mismatch fails explicitly.
    fixture
        .storage
        .execute(
            "UPDATE sessions SET user_id = ? WHERE session_key = ?",
            &["other-user", "foreign"],
        )
        .await
        .unwrap();
    assert_eq!(
        fixture
            .sessions
            .get_session_record("foreign")
            .await
            .unwrap()
            .unwrap()
            .user_id,
        "other-user"
    );
    let err = automation
        .scan_session("foreign", &fixture.binder, now)
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::PermissionDenied));
    assert_eq!(fixture.started_turn_count("foreign").await, 0);

    // 4. Missing automation_sessions binding fails explicitly (both un-registered Session
    // and orphaned Goal definition after deleting the automation_sessions row).
    let missing_ctx = fixture
        .seed_session("missing-binding", "user-1", None)
        .await;
    let err = automation
        .scan_session("missing-binding", &fixture.binder, now)
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::PermissionDenied));
    automation
        .store
        .register_session("user-1", &missing_ctx, false, &peer)
        .await
        .unwrap();
    automation
        .store
        .create_goal(&due_goal("g-missing", "missing-binding", now), None)
        .await
        .unwrap();
    let exec_pool = sqlx::SqlitePool::connect_with(
        sqlx::sqlite::SqliteConnectOptions::new().filename(home.path().join("execution.sqlite")),
    )
    .await
    .unwrap();
    sqlx::query("PRAGMA foreign_keys = OFF; DELETE FROM automation_sessions WHERE session_id = ?;")
        .bind("missing-binding")
        .execute(&exec_pool)
        .await
        .unwrap();
    let err = automation
        .scan_session("missing-binding", &fixture.binder, now)
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::PermissionDenied));
    assert_eq!(fixture.started_turn_count("missing-binding").await, 0);

    fixture.host.shutdown().await.unwrap();
}

#[tokio::test]
async fn single_turn_usage_and_goal_tokens_used_settlement_across_ordinary_and_dedicated_sessions()
{
    let home = tempfile::tempdir().unwrap();
    let db_path = home.path().join("product.sqlite");
    let now = chrono::Utc::now().timestamp();
    let fixture = HostFixture::open(
        home.path(),
        &db_path,
        FakeMode::BurstProgress,
        &[(TEST_AGENT_ID, "dedicated", true)],
    )
    .await;
    let ordinary_ctx = fixture.seed_session("ordinary", "user-1", None).await;
    let dedicated_ctx = fixture
        .seed_session("dedicated", "user-1", Some(TEST_AGENT_ID))
        .await;
    let peer = fixture.service.turns().core.peer_id().unwrap();
    let automation = fixture.service.automation().unwrap().clone();

    for (gid, sid, ctx) in [
        ("g-ord", "ordinary", &ordinary_ctx),
        ("g-ded", "dedicated", &dedicated_ctx),
    ] {
        automation
            .store
            .register_session("user-1", ctx, false, &peer)
            .await
            .unwrap();
        automation
            .store
            .create_goal(&due_goal(gid, sid, now), None)
            .await
            .unwrap();
    }

    automation
        .scan_automation_at(&fixture.binder, now)
        .await
        .unwrap();

    // Wait for both Turns to settle completely.
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let ord = fixture
                .store
                .active_turn_state("ordinary")
                .await
                .unwrap()
                .is_none();
            let ded = fixture
                .store
                .active_turn_state("dedicated")
                .await
                .unwrap()
                .is_none();
            if ord
                && ded
                && fixture
                    .store
                    .settlement(&AgentTurnRef::new(
                        "ordinary",
                        automation
                            .store
                            .goal("g-ord")
                            .await
                            .unwrap()
                            .latest_turn_id
                            .unwrap_or_default(),
                    ))
                    .await
                    .unwrap()
                    .is_some()
                && fixture
                    .store
                    .settlement(&AgentTurnRef::new(
                        "dedicated",
                        automation
                            .store
                            .goal("g-ded")
                            .await
                            .unwrap()
                            .latest_turn_id
                            .unwrap_or_default(),
                    ))
                    .await
                    .unwrap()
                    .is_some()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .unwrap();

    // Run settle_pending repeatedly and reconcile -> no double settlement in turn_usage or Goal.tokens_used.
    for (gid, sid, ctx) in [
        ("g-ord", "ordinary", &ordinary_ctx),
        ("g-ded", "dedicated", &dedicated_ctx),
    ] {
        automation.settle_pending(ctx).await.unwrap();
        automation.settle_pending(ctx).await.unwrap();
        fixture
            .service
            .turns()
            .reconcile_execution_events(sid)
            .await
            .unwrap();
        let goal = automation.store.goal(gid).await.unwrap();
        assert_eq!(goal.tokens_used, 128);
        assert_eq!(
            fixture.started_turn_count(sid).await,
            1,
            "settlement alone must not start a second turn"
        );
    }

    let exec_pool = sqlx::SqlitePool::connect_with(
        sqlx::sqlite::SqliteConnectOptions::new().filename(home.path().join("execution.sqlite")),
    )
    .await
    .unwrap();
    for sid in ["ordinary", "dedicated"] {
        let (rows, sum): (i64, i64) = sqlx::query_as(
            "SELECT COUNT(*), COALESCE(SUM(total_tokens), 0) FROM turn_usage WHERE session_id = ? AND finalized = 1",
        )
        .bind(sid)
        .fetch_one(&exec_pool)
        .await
        .unwrap();
        assert_eq!((rows, sum), (1, 128));
    }

    fixture.host.shutdown().await.unwrap();
}

#[tokio::test]
async fn execution_host_shutdown_awaits_inflight_automation_scan_tick() {
    let home = tempfile::tempdir().unwrap();
    let db_path = home.path().join("product.sqlite");
    let now = chrono::Utc::now().timestamp();
    let fixture = HostFixture::open(home.path(), &db_path, FakeMode::Release, &[]).await;
    let ctx = fixture.seed_session("ordinary", "user-1", None).await;
    let peer = fixture.service.turns().core.peer_id().unwrap();
    let automation = fixture.service.automation().unwrap().clone();

    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    automation.set_skill_resolver(Arc::new(BlockingSkills {
        entered: entered.clone(),
        release: release.clone(),
    }));
    automation
        .store
        .register_session("user-1", &ctx, false, &peer)
        .await
        .unwrap();
    automation
        .store
        .create_goal(&due_goal("g-ord", "ordinary", now), None)
        .await
        .unwrap();

    fixture.service.start_session_automation().unwrap();
    assert!(fixture.host.has_automation_scheduler());

    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .expect("scheduler tick must enter BlockingSkills");

    let shutdown_task = tokio::spawn({
        let host = fixture.host.clone();
        async move { host.shutdown().await }
    });
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(
        !shutdown_task.is_finished(),
        "ExecutionHost::shutdown must await the in-flight scan tick"
    );

    release.notify_waiters();
    tokio::time::timeout(Duration::from_secs(5), shutdown_task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(!fixture.host.has_automation_scheduler());
}
