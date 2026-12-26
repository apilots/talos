use super::*;
use crate::agents::{
    AgentDefinitions, AgentRuntime, ProviderBinder, ProviderRuntime, RuntimeAgentFactory,
};
use crate::computer::Manager;
use crate::config::ConfigReloadPlan;
use crate::plugins::PluginManagerService;
use crate::test_support::turn::{
    context, open_journal, FakeMode, FakeProvider, TestExecutionPort, TEST_AGENT_ID,
};
use crate::turns::LocalResourceBinder;
use agent_protocol::{
    AgentCapabilities, AgentDefinitionUpdateParams, AgentUserContentKind, AutomationCommand,
    AutomationCommandAction as Action, EnvironmentContext, NodeEnvironment,
};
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
    fn prepare(
        &self,
        def: AgentDefinition,
        _: &Config,
        binder: &mut ProviderBinder,
    ) -> TalosResult<AgentRuntime> {
        binder.bind(self.3.clone());
        Ok(AgentRuntime::new(
            def,
            Arc::new(|_, _| Ok(ConfigReloadPlan::new(|| {}))),
        ))
    }
    fn prepare_provider(
        &self,
        kind: AgentProviderKind,
        _: &Config,
        binder: &mut ProviderBinder,
    ) -> TalosResult<ProviderRuntime> {
        binder.bind(self.3.clone());
        Ok(ProviderRuntime::new(
            kind,
            Arc::new(|_| Ok(ConfigReloadPlan::new(|| {}))),
        ))
    }
    fn check_provider(
        &self,
        _: AgentProviderKind,
        _: Option<&ExternalAgentLaunchConfig>,
    ) -> Option<AgentProviderUnavailableReason> {
        None
    }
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
    host: Arc<TestExecutionPort>,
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
        Self::open_with_product_database(home, mode, agents_cfg, "product.sqlite").await
    }

    async fn open_with_product_database(
        home: &std::path::Path,
        mode: FakeMode,
        agents_cfg: &[(&str, &str, bool)],
        database: &str,
    ) -> Self {
        let mut cfg = Config::default()
            .with_runtime_paths(TalosPaths::from_home(home.to_owned()))
            .with_workspace_definition(WorkspaceDefinition::new("workspace-1", "/tmp"));
        crate::test_support::config::configure_model(&mut cfg);
        cfg.apply_derived_paths();
        cfg.agent.agents = agents_cfg
            .iter()
            .map(|(id, sid, en)| AgentDefinitionConfig {
                id: (*id).into(),
                name: format!("Agent {id}"),
                enabled: *en,
                description: None,
                conversation_session_id: Some((*sid).into()),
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
        let storage = Arc::new(
            SqliteStorage::new_with_max_connections(&home.join(database).to_string_lossy(), 1)
                .await
                .unwrap(),
        );
        crate::test_support::run_test_migrations(storage.pool()).await;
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
        let host = Arc::new(TestExecutionPort::new(&data_dir));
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
                session_gate: host.session_gate.clone(),
                session_owner: host.session_owner.clone(),
                environment: manager.clone(),
                peer_id: peer,
            },
            harnesses,
            host.binder.clone(),
            Arc::new(talos_llm_provider::ReloadableLlmProviderRouter::new(
                Arc::new(|_| Err(TalosError::internal("unused test router"))),
            )),
            host.finished.clone(),
            host.clone(),
            attachment,
        );
        let agents = Arc::new(SqliteAgentStore::new(storage.clone()));
        let cfg_snapshot = settings.read().unwrap().clone();
        let (service, sessions) = crate::test_support::service_fixture::service_from_caps(
            storage.clone(),
            &cfg_snapshot,
            caps,
        )
        .await;
        let service = service.with_agent_management(agents.clone());
        service.set_session_owner(host.session_owner.clone());
        service
            .install_session_automation(sessions.automation_store())
            .unwrap();
        service
            .automation()
            .unwrap()
            .set_skill_resolver(Arc::new(TestSkills(None)));
        Self {
            binder: host.binder.clone(),
            host,
            provider,
            service,
            manager,
            store,
            storage,
            sessions,
            agents,
            home: home.to_owned(),
        }
    }

    async fn seed_session(&self, sid: &str, agent_id: Option<&str>) -> AgentContext {
        let mut ctx = context(AgentTurnRef::new(sid, ""));
        ctx.session.bound_agent_id = agent_id.map(str::to_owned);
        ctx.session.workspace.user_id = "user-1".into();
        let mut default_cfg = Config::default();
        crate::test_support::config::configure_model(&mut default_cfg);
        ctx.model_selection =
            talos_types::resolve_default_model_selection(&default_cfg.llm).unwrap();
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
        self.sessions.insert_session_record(&rec).await.unwrap();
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
async fn foreground_loop_runs_twice_without_claiming_other_work() {
    let home = tempfile::tempdir().unwrap();
    let f = HostFixture::open(home.path(), FakeMode::Immediate, &[]).await;
    let actor = crate::Actor::regular("user-1");
    let sid = "foreground";
    let ctx = f.seed_session(sid, None).await;
    let auto = f.service.automation().unwrap();
    let mut tasks = Vec::new();
    for _ in 0..2 {
        let result = auto
            .automation_command(
                ctx.clone(),
                AutomationCommand {
                    owner: actor.user_id.clone(),
                    action: Action::Execute(AutomationAction::Loop {
                        action: LoopAction::Create {
                            prompt: "check".into(),
                            schedule: LoopSchedule::FixedInterval { minutes: 1 },
                        },
                    }),
                },
            )
            .await
            .unwrap()
            .result
            .unwrap();
        let Some(AutomationObjectRef::Loop { loop_id }) = result.created_object else {
            panic!("missing Loop identity");
        };
        tasks.push(auto.store.loop_task(&loop_id).await.unwrap());
    }
    let other = &tasks[0];
    let selected = &tasks[1];
    let target = AutomationObjectRef::Loop {
        loop_id: selected.id.clone(),
    };
    let tick = |now| {
        f.service
            .advance_foreground_automation_at(&actor, sid, &target, now)
    };
    let first_due = selected.next_due_at.unwrap();
    tick(first_due - 1).await.unwrap();
    assert_eq!(f.started_turns(sid).await, 0);
    tick(first_due).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while f.store.active_turn_state(sid).await.unwrap().is_some()
            || f.host.session_gate.is_reserved(sid)
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let before = auto.store.loop_task(&selected.id).await.unwrap();
    f.service
        .advance_foreground_automation_at(
            &actor,
            sid,
            &AutomationObjectRef::Goal {
                goal_id: "missing".into(),
            },
            first_due,
        )
        .await
        .unwrap();
    assert_eq!(auto.store.loop_task(&selected.id).await.unwrap(), before);
    // The next tick settles the first receipt without consuming the next interval.
    tick(first_due).await.unwrap();
    let first = auto.store.loop_task(&selected.id).await.unwrap();
    let first_turn = first.latest_turn_id.unwrap();
    let second_due = first.next_due_at.unwrap();
    tick(second_due - 1).await.unwrap();
    assert_eq!(f.started_turns(sid).await, 1);
    tick(second_due).await.unwrap();
    let second = auto.store.loop_task(&selected.id).await.unwrap();
    assert_ne!(second.latest_turn_id.unwrap(), first_turn);
    assert_eq!(f.started_turns(sid).await, 2);
    assert_eq!(&auto.store.loop_task(&other.id).await.unwrap(), other);
    assert!(auto.turns.pending_inputs(sid).unwrap().is_empty());
    assert!(!f.host.has_automation_scheduler());
    f.host.shutdown().await.unwrap();
}

#[tokio::test]
async fn foreground_goal_requires_the_authorized_current_object() {
    let home = tempfile::tempdir().unwrap();
    let f = HostFixture::open(home.path(), FakeMode::Immediate, &[]).await;
    let now = chrono::Utc::now().timestamp();
    let sid = "foreground";
    f.seed_goal("current", sid, None, now).await;
    let actor = crate::Actor::regular("user-1");
    let target = AutomationObjectRef::Goal {
        goal_id: "current".into(),
    };
    let error = f
        .service
        .advance_foreground_automation(&crate::Actor::regular("other"), sid, &target)
        .await
        .unwrap_err();
    assert!(error.is_code(ErrorCode::ResourceNotFound));
    for stale in [
        AutomationObjectRef::Goal {
            goal_id: "previous".into(),
        },
        AutomationObjectRef::Loop {
            loop_id: "current".into(),
        },
    ] {
        f.service
            .advance_foreground_automation_at(&actor, sid, &stale, now)
            .await
            .unwrap();
    }
    assert_eq!(f.started_turns(sid).await, 0);
    f.service
        .advance_foreground_automation_at(&actor, sid, &target, now)
        .await
        .unwrap();
    assert_eq!(f.started_turns(sid).await, 1);
    assert!(!f.host.has_automation_scheduler());
    f.host.shutdown().await.unwrap();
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

#[tokio::test]
async fn automation_turn_entry_rejects_stale_callers_and_replaced_occurrences() {
    let home = tempfile::tempdir().unwrap();
    let f = HostFixture::open(home.path(), FakeMode::Immediate, &[]).await;
    let sid = "automation-admission";
    let ctx = f.seed_session(sid, None).await;
    let turns = f.service.turns();
    let caller = AgentCaller {
        provider_kind: ctx.session.provider_kind,
        bound_agent_id: ctx.session.bound_agent_id.clone(),
        session_id: sid.into(),
        turn_id: "no-longer-active".into(),
    };
    let denied = turns
        .automation_tool_binding(&ctx.session, &caller)
        .unwrap_err();
    assert!(denied.is_code(ErrorCode::PermissionDenied));
    let enqueue = || {
        turns.enqueue_loop_occurrence(sid, "loop", crate::test_support::test_user_input("check"))
    };
    enqueue().unwrap();
    let first = turns.pending_inputs(sid).unwrap().remove(0);
    let QueuedMessageSource::Loop {
        loop_id,
        occurrence_id,
    } = first.source
    else {
        panic!("expected an automatic occurrence");
    };
    turns.withdraw_loop(sid, &loop_id).unwrap();
    enqueue().unwrap();
    assert!(turns
        .reserve_loop(sid, &loop_id, &occurrence_id)
        .await
        .unwrap()
        .is_none());
    let replacement = turns.pending_inputs(sid).unwrap().remove(0);
    assert_ne!(replacement.id, first.id);
    assert!(!turns.is_dispatching_input(sid, &replacement.id).unwrap());
    assert_eq!(f.started_turns(sid).await, 0);
    f.host.shutdown().await.unwrap();
}

#[tokio::test]
async fn timeline_captures_loop_changes_during_subscription_and_admission() {
    use crate::TimelineSubscriptionMessage;
    let home = tempfile::tempdir().unwrap();
    // Production opens both pools on the same migrated database. An empty Session
    // has product settings but no execution binding or journal yet.
    let mut f = HostFixture::open_with_product_database(
        home.path(),
        FakeMode::Immediate,
        &[],
        "execution.sqlite",
    )
    .await;
    f.service.events.set_shared_home(true);
    let sid = "observe";
    let actor = crate::Actor::regular("user-1");
    let ctx = f.seed_session(sid, None).await;
    assert!(f.store.session_scope(sid).await.unwrap().is_none());
    let turns = f.service.turns();
    let auto = f.service.automation().unwrap();
    // Hold the only product connection so the live changes fall inside subscription setup.
    let connection = f.storage.pool().acquire().await.unwrap();
    let mut opening = std::pin::pin!(f.service.open_timeline_subscription(
        &actor,
        SubscribeTimelineRequest {
            session_id: sid.into(),
            turn_id: None,
            since_event_id: None,
            replay_limit: Some(64),
            close_when_idle: Some(false),
            close_on_terminal: Some(false),
        }
    ));
    assert!(futures_util::poll!(&mut opening).is_pending());
    for session in ["other", sid] {
        turns
            .enqueue_loop_occurrence(
                session,
                "prior",
                crate::test_support::test_user_input("queued"),
            )
            .unwrap();
        auto.emit(session);
        turns.withdraw_loop(session, "prior").unwrap();
    }
    drop(connection);
    let mut stream = opening.await.unwrap();
    assert!(f.store.session_scope(sid).await.unwrap().is_none());
    async fn expect_changes(stream: &mut crate::TimelineSubscription, sid: &str, expected: &[u64]) {
        tokio::time::timeout(Duration::from_secs(5), async {
            let mut revisions = Vec::new();
            let mut automation_seen = false;
            while revisions.len() < expected.len() || !automation_seen {
                match stream.events.recv().await.unwrap() {
                    TimelineSubscriptionMessage::AutomationChanged(change) => {
                        assert_eq!(change.session_id, sid);
                        automation_seen = true;
                    }
                    TimelineSubscriptionMessage::MessageQueueChanged(change) => {
                        assert_eq!(change.session_id, sid);
                        revisions.push(change.revision);
                    }
                    TimelineSubscriptionMessage::Closed(_) => {
                        panic!("unexpected subscription close")
                    }
                    _ => {}
                }
            }
            assert_eq!(revisions, expected);
        })
        .await
        .unwrap();
    }
    expect_changes(&mut stream, sid, &[1, 2]).await;
    let created = auto
        .automation_command(
            ctx,
            AutomationCommand {
                owner: actor.user_id.clone(),
                action: Action::Execute(AutomationAction::Loop {
                    action: LoopAction::Create {
                        prompt: "check".into(),
                        schedule: LoopSchedule::FixedInterval { minutes: 1 },
                    },
                }),
            },
        )
        .await
        .unwrap()
        .result
        .unwrap()
        .created_object
        .unwrap();
    let AutomationObjectRef::Loop { ref loop_id } = created else {
        panic!("expected Loop")
    };
    let due = auto
        .store
        .loop_task(loop_id)
        .await
        .unwrap()
        .next_due_at
        .unwrap();
    f.service
        .advance_foreground_automation_at(&actor, sid, &created, due)
        .await
        .unwrap();
    expect_changes(&mut stream, sid, &[3, 4]).await;
    assert!(turns.pending_inputs(sid).unwrap().is_empty());
    f.host.shutdown().await.unwrap();
}

#[tokio::test]
async fn reading_automation_metadata_never_publishes_a_refresh() {
    let home = tempfile::tempdir().unwrap();
    let f = HostFixture::open(home.path(), FakeMode::Immediate, &[]).await;
    let sid = "read-only";
    let ctx = f
        .seed_goal("g", sid, None, chrono::Utc::now().timestamp())
        .await;
    let auto = f.service.automation().unwrap();
    let mut changes = auto.subscribe_changed();
    let mut queue = f.service.turns().subscribe_queue_changes();
    let command = |action| {
        auto.automation_command(
            ctx.clone(),
            AutomationCommand {
                owner: "user-1".into(),
                action,
            },
        )
    };
    let initial = command(Action::Snapshot).await.unwrap();
    for action in [
        Action::Watch(initial.revision.wrapping_add(1)),
        Action::List(AutomationListRequest {
            session_id: Some(sid.into()),
            scope: AutomationListScope::Unfinished,
            cursor: None,
            limit: None,
        }),
        Action::Execute(AutomationAction::Goal {
            action: GoalAction::Read {},
        }),
        Action::Execute(AutomationAction::Loop {
            action: LoopAction::List {},
        }),
    ] {
        assert_eq!(command(action).await.unwrap().snapshot, initial.snapshot);
    }
    assert!(matches!(
        changes.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));
    assert!(matches!(
        queue.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));
    f.host.shutdown().await.unwrap();
}
