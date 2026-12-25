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
use talos_store::session::{SessionStore, SqliteSessionStore};
use talos_types::{
    AgentProviderKind, AgentProviderUnavailableReason, AgentRef, AutomationAction, GoalStatus,
    LoopAction, LoopSchedule, SessionGoal, LOCAL_COMPUTER_ID,
};
use tokio::sync::Notify;

struct TestFactory(
    Arc<RwLock<Config>>,
    Arc<talos_store::SqliteExecutionStore>,
    PluginManagerService,
    BTreeMap<String, String>,
    FakeProvider,
);

impl RuntimeAgentFactory for TestFactory {
    fn config(&self) -> &Arc<RwLock<Config>> {
        &self.0
    }
    fn execution_store(&self) -> &Arc<talos_store::SqliteExecutionStore> {
        &self.1
    }
    fn plugin_manager(&self) -> &PluginManagerService {
        &self.2
    }
    fn provider_env(&self) -> &BTreeMap<String, String> {
        &self.3
    }
    fn launch_environment(&self, l: &ExternalAgentLaunchConfig) -> BTreeMap<String, String> {
        l.env.clone()
    }
    fn prepare(&self, def: AgentDefinition, _: &Config) -> TalosResult<AgentRuntime> {
        let harness = create_agent_harness(
            def.provider_kind(),
            Some(&def.id),
            self.4.clone(),
            self.1.clone(),
            Default::default(),
        );
        Ok(AgentRuntime {
            agent_id: def.id.clone(),
            harness: Some(harness),
            definition: Arc::new(RwLock::new(def)),
            admission_gate: Arc::new(tokio::sync::RwLock::new(true)),
            retired: Arc::new(AtomicBool::new(false)),
            prepare_config: Arc::new(|_, _| Ok(ConfigReloadPlan::new(|| {}))),
        })
    }
    fn prepare_provider(
        &self,
        kind: AgentProviderKind,
        _: &Config,
    ) -> TalosResult<ProviderRuntime> {
        let harness = create_agent_harness(
            kind,
            None,
            self.4.clone(),
            self.1.clone(),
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
        _: AgentProviderKind,
        _: &BTreeMap<String, String>,
    ) -> Option<AgentProviderUnavailableReason> {
        None
    }
    #[cfg(feature = "acp-provisioning")]
    fn start_provisioning(&self, _: &talos_guard_task::GuardTasks) {}
}

struct TestSkills(Option<(Arc<Notify>, Arc<Notify>)>);

impl AutomationSkillResolver for TestSkills {
    fn resolve<'a>(
        &'a self,
        _: &'a AgentContext,
        mode: AutomationMode,
    ) -> futures_util::future::BoxFuture<'a, TalosResult<SkillSelector>> {
        Box::pin(async move {
            if let Some((entered, release)) = &self.0 {
                entered.notify_waiters();
                release.notified().await;
            }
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
    home: std::path::PathBuf,
}

impl HostFixture {
    async fn open(
        home: &std::path::Path,
        mode: FakeMode,
        agents_cfg: &[(&str, &str, bool)],
    ) -> Self {
        let mut cfg = Config::default()
            .with_runtime_paths(TalosPaths::from_home(home.to_owned()))
            .with_workspace_definition(WorkspaceDefinition::new("workspace-1", "/tmp"));
        cfg.apply_derived_paths();
        cfg.agent.agents = agents_cfg
            .iter()
            .map(|(id, sid, en)| AgentDefinitionConfig {
                id: (*id).into(),
                name: format!("Agent {id}"),
                enabled: *en,
                description: None,
                conversation_session_id: Some((*sid).into()),
                revision: 1,
                workspace_scope: AgentWorkspaceScope::User,
                provider: None,
            })
            .collect();
        std::fs::create_dir_all(cfg.source_path().parent().unwrap()).unwrap();
        let mut v = serde_json::to_value(&cfg).unwrap();
        v["logging"].as_object_mut().unwrap().remove("file");
        v["storage"]
            .as_object_mut()
            .unwrap()
            .remove("connection_string");
        std::fs::write(cfg.source_path(), serde_json::to_vec(&v).unwrap()).unwrap();

        let settings = Arc::new(RwLock::new(cfg.reload().unwrap()));
        let store = open_journal(home).await;
        let plugins =
            PluginManagerService::with_manager(talos_plugin::PluginManager::with_state_store(
                settings.read().unwrap().agent.kernel.plugins.clone(),
                talos_plugin::PluginStateStore::new(home.join("plugin-state")),
            ));
        let base_p = FakeProvider::new(mode);
        let provider = base_p.clone().with_capabilities(AgentCapabilities {
            rich_input: vec![AgentUserContentKind::SkillSelection],
            ..AgentProvider::capabilities(&base_p).clone()
        });
        let harnesses = crate::agents::InstanceHarnesses::default();
        let defs = AgentDefinitions::new(
            Arc::new(TestFactory(
                settings.clone(),
                store.clone(),
                plugins.clone(),
                BTreeMap::new(),
                provider.clone(),
            )),
            harnesses.clone(),
        )
        .unwrap();
        let manager = Arc::new(
            Manager::new(settings.clone(), Some(home.into()))
                .with_plugin_manager(plugins)
                .with_execution_history(store.clone())
                .with_agent_definitions(defs)
                .with_worktrees(Arc::new(crate::workspace::WorktreeService::new(
                    store.clone(),
                    home.to_owned(),
                ))),
        );
        let data_dir = settings.read().unwrap().talos_paths().data_dir.clone();
        let gate = crate::turns::SessionGate::new(data_dir.join("execution-admission"));
        let binder: LocalResourceBinder =
            Arc::new(|_| Box::pin(async { Ok(Box::new(()) as Box<dyn Send>) }));
        let host = Arc::new(ExecutionHost {
            attached: std::sync::atomic::AtomicBool::new(true),
            session_owner: talos_run_control::SessionOwner::new(
                data_dir.join("session-locks"),
                talos_error::SessionOwnerKind::Server,
            ),
            session_gate: gate.clone(),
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
        let caps = crate::turns::ExecutionCapabilities::live(
            crate::turns::JournalCapabilities {
                execution_store: store.clone(),
                config: settings.clone(),
                worktrees: Arc::new(crate::workspace::WorktreeService::new(
                    store.clone(),
                    home.to_owned(),
                )),
                session_gate: gate,
                session_owner: host.session_owner(),
                environment: manager.clone(),
                peer_id: peer,
            },
            harnesses,
            binder.clone(),
            crate::computer::runtime::model_router(
                settings.clone(),
                crate::computer::runtime::test_llm_provider_factory(),
            ),
            host.finished.clone(),
            host.clone(),
            attachment,
        );
        let storage = Arc::new(
            SqliteStorage::new_with_max_connections(
                &home.join("product.sqlite").to_string_lossy(),
                1,
            )
            .await
            .unwrap(),
        );
        crate::test_support::run_test_migrations(storage.pool()).await;
        let agents = Arc::new(SqliteAgentStore::new(storage.clone()));
        let cfg_snapshot = settings.read().unwrap().clone();
        let (service, sessions) = crate::test_support::service_fixture::service_from_caps(
            storage.clone(),
            &cfg_snapshot,
            caps,
        )
        .await;
        let service = service.with_agent_management(agents.clone());
        service.set_session_owner(host.session_owner());
        service
            .install_session_automation(sessions.automation_store())
            .unwrap();
        service
            .automation()
            .unwrap()
            .set_skill_resolver(Arc::new(TestSkills(None)));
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
            home: home.to_owned(),
        }
    }

    async fn seed_session(&self, sid: &str, agent_id: Option<&str>) -> AgentContext {
        let mut ctx = context(AgentTurnRef::new(sid, ""));
        ctx.session.bound_agent_id = agent_id.map(str::to_owned);
        ctx.session.workspace.user_id = "user-1".into();
        let mut rec = crate::test_support::test_session_record(sid);
        (
            rec.provider_kind,
            rec.bound_agent_id,
            rec.workspace_id,
            rec.user_id,
        ) = (
            ctx.session.provider_kind,
            ctx.session.bound_agent_id.clone(),
            ctx.session.workspace.workspace_id.clone(),
            "user-1".into(),
        );
        rec.conf = talos_types::SessionConfigOverridePolicy::single_model_selection_conf(
            &ctx.model_selection,
        );
        self.sessions.insert_session_record(&rec).await.unwrap();
        if let Some(aid) = agent_id {
            self.agents
                .save_binding(
                    &AgentRef {
                        node_id: LOCAL_COMPUTER_ID.into(),
                        agent_id: aid.into(),
                    },
                    &agent_protocol::AgentDefinitionObservation {
                        agent_id: aid.into(),
                        name: format!("Agent {aid}"),
                        enabled: true,
                        provider_kind: AgentProviderKind::Kernel,
                        provider_available: true,
                        definition_revision: 1,
                        system: false,
                        conversation_session_id: Some(sid.into()),
                    },
                )
                .await
                .unwrap();
        }
        ctx
    }

    async fn register_goal(&self, gid: &str, sid: &str, ctx: &AgentContext, now: i64) {
        let auto = self.service.automation().unwrap();
        auto.store
            .register_session(
                "user-1",
                ctx,
                false,
                &self.service.turns().core.peer_id().unwrap(),
            )
            .await
            .unwrap();
        auto.store
            .create_goal(
                &SessionGoal {
                    id: gid.into(),
                    session_id: sid.into(),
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
                },
                None,
            )
            .await
            .unwrap();
    }

    async fn seed_goal(
        &self,
        gid: &str,
        sid: &str,
        agent_id: Option<&str>,
        now: i64,
    ) -> AgentContext {
        let ctx = self.seed_session(sid, agent_id).await;
        self.register_goal(gid, sid, &ctx, now).await;
        ctx
    }

    async fn started_turns(&self, sid: &str) -> usize {
        let Some(session) = self.store.session_scope(sid).await.unwrap() else {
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
            .filter(|e| matches!(e.event.payload, AgentEventPayload::TurnStarted(_)))
            .count()
    }

    async fn assert_rejected(&self, sid: &str, now: i64, code: ErrorCode) {
        let err = self
            .service
            .automation()
            .unwrap()
            .scan_session(sid, &self.binder, now)
            .await
            .unwrap_err();
        assert!(err.is_code(code), "expected {code:?}, got {err:?}");
        assert_eq!(self.started_turns(sid).await, 0);
    }

    async fn exec_pool(&self) -> sqlx::SqlitePool {
        sqlx::SqlitePool::connect_with(
            sqlx::sqlite::SqliteConnectOptions::new().filename(self.home.join("execution.sqlite")),
        )
        .await
        .unwrap()
    }
}

#[tokio::test]
async fn ordinary_and_dedicated_sessions_survive_restart_duplicate_scans_and_busy_primary() {
    let home = tempfile::tempdir().unwrap();
    let now = chrono::Utc::now().timestamp();
    let first = HostFixture::open(
        home.path(),
        FakeMode::Release,
        &[(TEST_AGENT_ID, "dedicated", true)],
    )
    .await;
    first.seed_goal("g-ord", "ordinary", None, now).await;
    let dedicated_ctx = first.seed_session("dedicated", Some(TEST_AGENT_ID)).await;
    let auto = first.service.automation().unwrap().clone();
    auto.store
        .register_session(
            "user-1",
            &dedicated_ctx,
            false,
            &first.service.turns().core.peer_id().unwrap(),
        )
        .await
        .unwrap();
    auto.automation_command(
        dedicated_ctx,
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
    let orig = auto
        .store
        .snapshot("dedicated")
        .await
        .unwrap()
        .loops
        .remove(0);
    let mut due = orig.clone();
    due.next_due_at = Some(now - 5);
    auto.store.replace_loop(&orig, &due).await.unwrap();
    first.host.shutdown().await.unwrap();
    drop(first);

    let restarted = HostFixture::open(
        home.path(),
        FakeMode::Release,
        &[(TEST_AGENT_ID, "dedicated", true)],
    )
    .await;
    let r_auto = restarted.service.automation().unwrap().clone();
    let other_owner = talos_run_control::SessionOwner::new(
        home.path().join("data/session-locks"),
        talos_error::SessionOwnerKind::Server,
    );
    let held = (
        other_owner.pin("ordinary").unwrap(),
        other_owner.pin("dedicated").unwrap(),
    );
    restarted
        .assert_rejected("ordinary", now, ErrorCode::SessionHeld)
        .await;
    restarted
        .assert_rejected("dedicated", now, ErrorCode::SessionHeld)
        .await;
    drop((held, other_owner));

    r_auto
        .scan_automation_at(&restarted.binder, now)
        .await
        .unwrap();
    r_auto
        .scan_automation_at(&restarted.binder, now + 1)
        .await
        .unwrap();
    r_auto
        .scan_session("ordinary", &restarted.binder, now + 2)
        .await
        .unwrap();
    r_auto
        .scan_session("dedicated", &restarted.binder, now + 2)
        .await
        .unwrap();

    assert_eq!(
        (
            restarted.started_turns("ordinary").await,
            restarted.started_turns("dedicated").await
        ),
        (1, 1)
    );
    assert_eq!(
        restarted
            .sessions
            .find_agent_conversation("dedicated")
            .await
            .unwrap(),
        Some((TEST_AGENT_ID.to_owned(), false))
    );
    assert_eq!(
        restarted
            .storage
            .query(
                "SELECT COUNT(*) AS cnt FROM sessions WHERE settings IS NOT NULL",
                &[]
            )
            .await
            .unwrap()[0]
            .get_i64("cnt")
            .unwrap(),
        2
    );
    assert_eq!(
        restarted
            .storage
            .query(
                "SELECT COUNT(*) AS cnt FROM agents WHERE agent_id = ? AND retired = 0",
                &[TEST_AGENT_ID]
            )
            .await
            .unwrap()[0]
            .get_i64("cnt")
            .unwrap(),
        1
    );
    restarted.provider.release.notify_waiters();
    restarted.host.shutdown().await.unwrap();
}

#[tokio::test]
async fn reauthorization_rejects_revoked_access_and_missing_bindings_explicitly() {
    let home = tempfile::tempdir().unwrap();
    let now = chrono::Utc::now().timestamp();
    let f = HostFixture::open(
        home.path(),
        FakeMode::Release,
        &[
            (TEST_AGENT_ID, "dedicated", true),
            ("retired-agent", "dedicated-retired", true),
        ],
    )
    .await;
    f.seed_goal("g-ded", "dedicated", Some(TEST_AGENT_ID), now)
        .await;
    f.seed_goal("g-ret", "dedicated-retired", Some("retired-agent"), now)
        .await;
    f.seed_goal("g-ord", "ordinary", None, now).await;
    f.seed_goal("g-for", "foreign", None, now).await;

    let env_ctx = EnvironmentContext {
        user_id: "user-1".into(),
        username: None,
        workspace_id: Some("workspace-1".into()),
    };
    let cur = f
        .manager
        .read_agent_definition(
            env_ctx.clone(),
            agent_protocol::AgentDefinitionReadParams {
                agent_id: TEST_AGENT_ID.into(),
            },
        )
        .await
        .unwrap();
    f.manager
        .update_agent_definition(
            env_ctx,
            AgentDefinitionUpdateParams {
                agent_id: TEST_AGENT_ID.into(),
                expected_definition_revision: cur.definition_revision,
                name: cur.name,
                enabled: false,
                description: String::new(),
            },
        )
        .await
        .unwrap();
    f.assert_rejected("dedicated", now, ErrorCode::Conflict)
        .await;

    f.agents
        .retire_definition(&AgentRef {
            node_id: LOCAL_COMPUTER_ID.into(),
            agent_id: "retired-agent".into(),
        })
        .await
        .unwrap();
    f.assert_rejected("dedicated-retired", now, ErrorCode::Conflict)
        .await;

    assert!(f.sessions.delete_session_record("ordinary").await.unwrap());
    f.assert_rejected("ordinary", now, ErrorCode::SessionNotFound)
        .await;

    f.storage
        .execute(
            "UPDATE sessions SET user_id = ? WHERE session_key = ?",
            &["other-user", "foreign"],
        )
        .await
        .unwrap();
    f.assert_rejected("foreign", now, ErrorCode::PermissionDenied)
        .await;

    let missing_ctx = f.seed_session("missing-binding", None).await;
    f.assert_rejected("missing-binding", now, ErrorCode::PermissionDenied)
        .await;
    f.register_goal("g-missing", "missing-binding", &missing_ctx, now)
        .await;
    sqlx::query("PRAGMA foreign_keys = OFF; DELETE FROM automation_sessions WHERE session_id = ?;")
        .bind("missing-binding")
        .execute(&f.exec_pool().await)
        .await
        .unwrap();
    f.assert_rejected("missing-binding", now, ErrorCode::PermissionDenied)
        .await;
    f.host.shutdown().await.unwrap();
}

#[tokio::test]
async fn single_turn_usage_and_goal_tokens_used_settlement_across_ordinary_and_dedicated_sessions()
{
    let home = tempfile::tempdir().unwrap();
    let now = chrono::Utc::now().timestamp();
    let f = HostFixture::open(
        home.path(),
        FakeMode::BurstProgress,
        &[(TEST_AGENT_ID, "dedicated", true)],
    )
    .await;
    let ord_ctx = f.seed_goal("g-ord", "ordinary", None, now).await;
    let ded_ctx = f
        .seed_goal("g-ded", "dedicated", Some(TEST_AGENT_ID), now)
        .await;
    let auto = f.service.automation().unwrap().clone();
    auto.scan_automation_at(&f.binder, now).await.unwrap();

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let mut ready = true;
            for (gid, sid) in [("g-ord", "ordinary"), ("g-ded", "dedicated")] {
                let tid = auto
                    .store
                    .goal(gid)
                    .await
                    .unwrap()
                    .latest_turn_id
                    .unwrap_or_default();
                ready &= f.store.active_turn_state(sid).await.unwrap().is_none()
                    && f.store
                        .settlement(&AgentTurnRef::new(sid, tid))
                        .await
                        .unwrap()
                        .is_some();
            }
            if ready {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .unwrap();

    let pool = f.exec_pool().await;
    for (gid, sid, ctx) in [
        ("g-ord", "ordinary", &ord_ctx),
        ("g-ded", "dedicated", &ded_ctx),
    ] {
        auto.settle_pending(ctx).await.unwrap();
        auto.settle_pending(ctx).await.unwrap();
        f.service
            .turns()
            .reconcile_execution_events(sid)
            .await
            .unwrap();
        assert_eq!(auto.store.goal(gid).await.unwrap().tokens_used, 128);
        assert_eq!(f.started_turns(sid).await, 1);
        let row: (i64, i64) = sqlx::query_as("SELECT COUNT(*), COALESCE(SUM(total_tokens), 0) FROM turn_usage WHERE session_id = ? AND finalized = 1")
            .bind(sid).fetch_one(&pool).await.unwrap();
        assert_eq!(row, (1, 128));
    }
    f.host.shutdown().await.unwrap();
}

#[tokio::test]
async fn execution_host_shutdown_awaits_inflight_automation_scan_tick() {
    let home = tempfile::tempdir().unwrap();
    let now = chrono::Utc::now().timestamp();
    let f = HostFixture::open(home.path(), FakeMode::Release, &[]).await;
    let (entered, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    f.service
        .automation()
        .unwrap()
        .set_skill_resolver(Arc::new(TestSkills(Some((
            entered.clone(),
            release.clone(),
        )))));
    f.seed_goal("g-ord", "ordinary", None, now).await;
    f.service.start_session_automation().unwrap();
    assert!(f.host.has_automation_scheduler());
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .unwrap();

    let shutdown = tokio::spawn({
        let host = f.host.clone();
        async move { host.shutdown().await }
    });
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(!shutdown.is_finished());
    release.notify_waiters();
    tokio::time::timeout(Duration::from_secs(5), shutdown)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(!f.host.has_automation_scheduler());
}
