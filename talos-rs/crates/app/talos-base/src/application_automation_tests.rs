use super::*;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use talos_auth::{AuthService, OpenModeUserService, RequestIdentity};
use talos_config::{Config, TalosPaths};
use talos_fs::FileSystem;
use talos_service::{NodeAccess, TalosService, TimelineEventService};
use talos_storage::SqliteStorage;
use talos_store::node::{
    ListNodesParams, NodePageRecord, NodeRecord, NodeStore, RenameNodeParams, SetNodeStatusParams,
    SqliteNodeStore,
};
use talos_store::project::SqliteProjectStore;
use talos_store::session::SqliteSessionStore;
use talos_types::{NodeInfo, NodeStatus};
use tokio::sync::Notify;

struct TestAuthService;

#[async_trait::async_trait]
impl AuthService for TestAuthService {
    async fn logout(&self, _: &RequestIdentity) -> TalosResult<()> {
        Ok(())
    }

    async fn verify_access_token(&self, _: &str) -> TalosResult<RequestIdentity> {
        Ok(RequestIdentity::auth_disabled())
    }
}

struct CountingNodeStore {
    inner: Arc<SqliteNodeStore>,
    get_calls: Arc<AtomicUsize>,
}

#[async_trait::async_trait]
impl NodeStore for CountingNodeStore {
    async fn upsert_local(&self, status: NodeStatus, now_at: i64) -> TalosResult<NodeRecord> {
        self.inner.upsert_local(status, now_at).await
    }

    async fn get(&self, node_id: &str) -> TalosResult<Option<NodeRecord>> {
        self.get_calls.fetch_add(1, Ordering::SeqCst);
        self.inner.get(node_id).await
    }

    async fn delete_owned(&self, node_id: &str, owner: &str) -> TalosResult<()> {
        self.inner.delete_owned(node_id, owner).await
    }

    async fn list(&self, params: ListNodesParams) -> TalosResult<NodePageRecord> {
        self.inner.list(params).await
    }

    async fn rename(&self, params: RenameNodeParams) -> TalosResult<NodeRecord> {
        self.inner.rename(params).await
    }

    async fn set_status(&self, params: SetNodeStatusParams) -> TalosResult<NodeRecord> {
        self.inner.set_status(params).await
    }

    async fn cache_remote_computer(&self, node: &NodeInfo) -> TalosResult<()> {
        self.inner.cache_remote_computer(node).await
    }
}

async fn maintenance_fixture(
    home: &std::path::Path,
) -> (
    Config,
    Arc<CountingNodeStore>,
    Arc<TalosService>,
    DreamMemoryMaintenance,
) {
    let paths = TalosPaths::from_home(home.to_path_buf());
    paths.ensure_base_dirs().unwrap();
    let mut config = Config::default().with_runtime_paths(paths);
    config.apply_derived_paths();
    config.automation.profile_usage_retention.cron = "0 0 0 1 1 *".into();
    config.automation.dream_memory_maintenance.cron = "0 0 0 1 1 *".into();

    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let migration_dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite");
    talos_store::migration::run_migrations(storage.pool(), &migration_dir)
        .await
        .unwrap();

    let sqlite_nodes = Arc::new(SqliteNodeStore::new(&storage));
    let counting_nodes = Arc::new(CountingNodeStore {
        inner: sqlite_nodes.clone(),
        get_calls: Arc::new(AtomicUsize::new(0)),
    });
    let sessions = Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap());
    let projects = Arc::new(SqliteProjectStore::new(storage).await.unwrap());
    let node_access = NodeAccess::local(
        counting_nodes.clone(),
        Arc::new(agent_protocol::KeyedLocks::default()),
    );
    let service = Arc::new(TalosService::new(
        node_access,
        sessions.clone(),
        projects,
        Arc::new(TimelineEventService::new()),
        config.clone(),
        Arc::new(TestAuthService),
        Arc::new(OpenModeUserService),
    ));
    let memory = DreamMemoryMaintenance::new(
        service.clone(),
        config.automation.dream_memory_maintenance.clone(),
    );
    (config, counting_nodes, service, memory)
}

#[tokio::test]
async fn start_maintenance_disables_background_jobs_when_host_maintenance_is_false() {
    let home = tempfile::tempdir().unwrap();
    let (config, nodes, service, memory) = maintenance_fixture(home.path()).await;

    let automation = start_maintenance(nodes.clone(), service, &config, memory, Vec::new(), false)
        .await
        .unwrap();
    assert!(automation.jobs().await.unwrap().is_empty());
    assert_eq!(nodes.get_calls.load(Ordering::SeqCst), 0);
    automation.shutdown().await.unwrap();
}

#[tokio::test]
async fn maintenance_lock_prevents_concurrent_execution_and_allows_takeover_after_release() {
    let home = tempfile::tempdir().unwrap();
    let paths = TalosPaths::from_home(home.path().to_path_buf());
    paths.ensure_base_dirs().unwrap();
    let mut config = Config::default().with_runtime_paths(paths);
    config.apply_derived_paths();
    let lock_path = maintenance_lock_path(&config);

    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let first_runs = Arc::new(AtomicUsize::new(0));
    let second_runs = Arc::new(AtomicUsize::new(0));

    let first_handle = tokio::spawn({
        let lock_path = lock_path.clone();
        let entered = Arc::clone(&entered);
        let release = Arc::clone(&release);
        let first_runs = Arc::clone(&first_runs);
        async move {
            run_with_maintenance_lock(lock_path, "profile-usage-retention", move || async move {
                first_runs.fetch_add(1, Ordering::SeqCst);
                entered.notify_one();
                release.notified().await;
                Ok(())
            })
            .await
        }
    });

    tokio::time::timeout(Duration::from_secs(3), entered.notified())
        .await
        .unwrap();

    // Concurrent runner sharing the same data_dir skips cleanly while first holds the lock.
    run_with_maintenance_lock(lock_path.clone(), "dream-memory-maintenance", {
        let second_runs = Arc::clone(&second_runs);
        move || async move {
            second_runs.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    })
    .await
    .unwrap();
    assert_eq!(first_runs.load(Ordering::SeqCst), 1);
    assert_eq!(second_runs.load(Ordering::SeqCst), 0);

    // Release first runner -> lock drops and second runner seamlessly takes over.
    release.notify_one();
    first_handle.await.unwrap().unwrap();

    run_with_maintenance_lock(lock_path, "dream-memory-maintenance", {
        let second_runs = Arc::clone(&second_runs);
        move || async move {
            second_runs.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    })
    .await
    .unwrap();
    assert_eq!(second_runs.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn start_maintenance_skips_while_shared_data_dir_lock_held_and_takes_over_after_release() {
    let home = tempfile::tempdir().unwrap();
    let (config, nodes, service, memory) = maintenance_fixture(home.path()).await;
    let lock_path = maintenance_lock_path(&config);

    // Simulate process A holding the exclusive cross-process maintenance lock.
    let process_a_lock = talos_fs::std_fs()
        .try_file_lock(&lock_path)
        .unwrap()
        .expect("initial maintenance lock must succeed");

    // Process B starts against the same TALOS_HOME / data_dir; cron_on_start skips cleanly.
    let automation = start_maintenance(nodes.clone(), service, &config, memory, Vec::new(), true)
        .await
        .unwrap();
    assert_eq!(automation.jobs().await.unwrap().len(), 2);
    assert_eq!(nodes.get_calls.load(Ordering::SeqCst), 0);

    // Manual run_once while lock is held also skips cleanly with zero errors.
    automation
        .run_once("profile-usage-retention")
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let jobs = automation.jobs().await.unwrap();
            let job = jobs
                .iter()
                .find(|job| job.name == "profile-usage-retention")
                .unwrap();
            if !job.running && job.last_finished_at.is_some() {
                assert_eq!(job.last_error, None);
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(nodes.get_calls.load(Ordering::SeqCst), 0);

    // Process A exits / releases its lock -> Process B seamlessly takes over.
    drop(process_a_lock);
    automation
        .run_once("profile-usage-retention")
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while nodes.get_calls.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(nodes.get_calls.load(Ordering::SeqCst), 1);

    automation.shutdown().await.unwrap();
}

fn migrations_dir() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite")
}

fn test_runtime_config(home: &std::path::Path, db: &str, llm_base_url: Option<&str>) -> Config {
    use talos_config::ProviderModelConfig;
    let paths = TalosPaths::from_home(home.to_path_buf());
    paths.ensure_base_dirs().unwrap();
    let mut config = Config::default().with_runtime_paths(paths);
    config.apply_derived_paths();
    config.gateway.auth = false;
    config.storage.connection_string = db.into();
    config.agent.kernel.plugins.sources.clear();
    config.agent.kernel.plugins.roots.clear();
    if let Some(base_url) = llm_base_url {
        config.llm = serde_json::from_value(serde_json::json!({
            "provider": "local-test", "model": "review", "custom_providers": {
                "local-test": { "name": "Local test", "protocol": "chat", "base_url": base_url, "models": [{ "id": "review" }] }
            }
        }))
        .unwrap();
    } else {
        config.llm.anthropic.models = vec![ProviderModelConfig {
            name: config.llm.model.clone(),
            context_window: 32_768,
            ..ProviderModelConfig::new(config.llm.model.clone())
        }];
    }
    std::fs::create_dir_all(config.source_path().parent().unwrap()).unwrap();
    crate::tests::persist_fixture_config(&config);
    config
}

async fn build_runtime(
    config: Config,
    kind: talos_error::SessionOwnerKind,
    product: crate::LocalProduct,
) -> crate::TalosApplicationRuntime {
    crate::application_runtime::build_application_runtime_with_policy(
        config,
        Some(&migrations_dir()),
        crate::SessionOwnershipPolicy { kind },
        product,
        crate::ComputerRegistration::LocalOnly,
    )
    .await
    .unwrap()
}

async fn shutdown_runtime(runtime: crate::TalosApplicationRuntime) {
    runtime.shutdown().await.unwrap();
    runtime.shutdown_host().await.unwrap();
    runtime.auth_service.shutdown().await;
}

#[tokio::test]
async fn failed_startup_releases_the_home_before_and_after_maintenance_starts() {
    use talos_auth::CloudSessionCache;
    use talos_error::SessionOwnerKind;

    let home = tempfile::tempdir().unwrap();
    let config = test_runtime_config(home.path(), ":memory:", None);
    let cache = CloudSessionCache::for_talos_home(home.path());
    std::fs::create_dir_all(cache.path().parent().unwrap()).unwrap();
    std::fs::write(cache.path(), "{").unwrap();
    let lock = config.talos_paths().data_dir.join("execution.lock");
    let start = |config| async move {
        crate::application_runtime::build_application_runtime_with_policy(
            config,
            Some(&migrations_dir()),
            crate::SessionOwnershipPolicy {
                kind: SessionOwnerKind::Desktop,
            },
            crate::LocalProduct::Desktop,
            crate::ComputerRegistration::LocalOnly,
        )
        .await
    };
    let error = start(config.clone()).await.err().expect("invalid cache");
    assert!(error.is_code(talos_error::ErrorCode::InternalError));
    assert!(!lock.exists());
    assert!(!maintenance_lock_path(&config).exists());
    std::fs::remove_file(cache.path()).unwrap();

    // The first GuardTask rejects a zero interval after the maintenance scheduler starts.
    let mut invalid = config.clone();
    invalid
        .agent
        .kernel
        .tools
        .bash
        .output_log
        .cleanup_interval_secs = 0;
    let error = start(invalid).await.err().expect("invalid guard interval");
    assert!(error.is_code(talos_error::ErrorCode::InvalidRequest));
    assert!(maintenance_lock_path(&config).exists());
    assert!(talos_fs::std_fs().try_file_lock(&lock).unwrap().is_some());

    let runtime = start(config).await.unwrap();
    shutdown_runtime(runtime).await;
}

#[tokio::test]
async fn desktop_and_server_start_maintenance_and_session_scheduler_while_cli_roles_and_management_start_neither(
) {
    use talos_error::SessionOwnerKind;

    let matrix = [
        (
            SessionOwnerKind::Desktop,
            crate::LocalProduct::Desktop,
            true,
        ),
        (SessionOwnerKind::Tui, crate::LocalProduct::Tui, false),
        (SessionOwnerKind::Exec, crate::LocalProduct::Tui, false),
        (SessionOwnerKind::Cli, crate::LocalProduct::Tui, false),
    ];
    #[cfg(feature = "server")]
    let extra = [(SessionOwnerKind::Server, crate::LocalProduct::Server, true)];
    #[cfg(not(feature = "server"))]
    let extra: [(SessionOwnerKind, crate::LocalProduct, bool); 0] = [];

    for (kind, product, expected) in matrix.into_iter().chain(extra) {
        let home = tempfile::tempdir().unwrap();
        let runtime = build_runtime(
            test_runtime_config(home.path(), ":memory:", None),
            kind,
            product,
        )
        .await;
        assert_eq!(
            runtime.automation.jobs().await.unwrap().len(),
            if expected { 2 } else { 0 }
        );
        assert_eq!(
            runtime
                .execution_host
                .as_ref()
                .unwrap()
                .has_automation_scheduler(),
            expected,
            "{kind:?}"
        );
        runtime.shutdown().await.unwrap();
        if expected {
            assert!(!runtime
                .execution_host
                .as_ref()
                .unwrap()
                .has_automation_scheduler());
        }
        runtime.shutdown_host().await.unwrap();
        runtime.auth_service.shutdown().await;
    }

    // Management-only assembly starts neither host maintenance nor an execution host/scheduler.
    let mgmt_home = tempfile::tempdir().unwrap();
    let db = mgmt_home.path().join("management.sqlite");
    let mgmt_config = test_runtime_config(mgmt_home.path(), &db.to_string_lossy(), None);
    let mgmt = crate::application_runtime::build_product_runtime(
        mgmt_config.clone(),
        Some(&migrations_dir()),
        false,
    )
    .await
    .unwrap();
    let exec_lock = mgmt_config
        .talos_paths()
        .data_dir
        .join("worker/execution.lock");
    assert!(talos_fs::std_fs()
        .try_file_lock(&exec_lock)
        .unwrap()
        .is_some());
    mgmt.auth_service.shutdown().await;
}

#[tokio::test]
async fn tui_role_does_not_implicitly_trigger_goal_on_turn_completion_or_queue_advance() {
    use talos_error::SessionOwnerKind;
    use talos_types::{
        AgentProviderKind, AgentUserContent, AgentUserInput, GoalStatus, MessageQueueAddRequest,
        SessionGoal, SessionHistoryRequest, StartTurnRequest, UserPermissionMode,
        AUTOMATION_INITIAL_DELAY_SECONDS,
    };

    let (turn1_entered, turn1_release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let stream_calls = Arc::new(AtomicUsize::new(0));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let model = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post({
            let (entered, release, calls) = (turn1_entered.clone(), turn1_release.clone(), stream_calls);
            move |axum::Json(request): axum::Json<serde_json::Value>| async move {
                use axum::response::IntoResponse;
                if request["stream"] != true {
                    return axum::Json(serde_json::json!({
                        "id":"title", "model":"review",
                        "choices":[{"index":0,"message":{"role":"assistant","content":"TUI session"},"finish_reason":"stop"}],
                        "usage":{"prompt_tokens":10,"completion_tokens":2,"total_tokens":12}
                    }))
                    .into_response();
                }
                if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    entered.notify_one();
                    release.notified().await;
                }
                (
                    [("content-type", "text/event-stream")],
                    "data: {\"id\":\"reply\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Done.\"}}]}\n\n\
                     data: {\"id\":\"reply\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
                     data: [DONE]\n\n",
                )
                    .into_response()
            }
        }),
    );
    let upstream = tokio::spawn(async move { axum::serve(listener, model).await.unwrap() });

    let home = tempfile::tempdir().unwrap();
    let runtime = build_runtime(
        test_runtime_config(home.path(), ":memory:", Some(&endpoint)),
        SessionOwnerKind::Tui,
        crate::LocalProduct::Tui,
    )
    .await;
    assert!(!runtime
        .execution_host
        .as_ref()
        .unwrap()
        .has_automation_scheduler());

    let actor = talos_service::Actor::auth_disabled();
    let session_id = "tui-no-implicit-goal";
    runtime
        .gateway
        .start_turn(
            &actor,
            talos_types::talos::SessionSource::http(),
            StartTurnRequest {
                provider_kind: Some(AgentProviderKind::Kernel),
                git_placement: None,
                node_id: None,
                session_id: session_id.into(),
                input: AgentUserInput {
                    content: vec![AgentUserContent::Text {
                        text: "first turn".into(),
                    }],
                },
                model_selection: None,
                user_permission_mode: Some(UserPermissionMode::FullAccess),
                project_id: None,
                current_directory: None,
                client_request_id: Some("tui-turn-1".into()),
            },
            None,
        )
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), turn1_entered.notified())
        .await
        .unwrap();

    let now = chrono::Utc::now().timestamp();
    let exec_store = runtime.execution.as_ref().unwrap().execution_store();
    let automation_store = talos_store::SqliteExecutionAutomationStore::new(exec_store.clone());
    let session_ctx = exec_store.session_scope(session_id).await.unwrap().unwrap();
    let record = runtime
        .session_store
        .load_hydrated_session(session_id)
        .await
        .unwrap()
        .unwrap();
    let model_selection = record.conf.model_selection.clone().unwrap_or_else(|| {
        talos_types::resolve_default_model_selection(&runtime.config.llm).unwrap()
    });
    let agent_context = agent_protocol::AgentContext {
        tree_identity: talos_types::SessionTreeIdentity::Primary,
        history_cursor: None,
        session: session_ctx,
        turn_id: String::new(),
        project_id: record.project_id,
        working_directory: record.current_directory,
        environment: None,
        model: None,
        model_selection,
        permission_mode: record.conf.user_permission_mode,
    };
    automation_store
        .register_session(&record.user_id, &agent_context, &runtime.host_id)
        .await
        .unwrap();
    automation_store
        .create_goal(
            &SessionGoal {
                id: "tui-due-goal".into(),
                session_id: session_id.into(),
                objective: "must not auto-start under Tui".into(),
                status: GoalStatus::Active,
                objective_revision: 1,
                token_budget: None,
                tokens_used: 0,
                latest_turn_id: None,
                completion_evidence: None,
                pause_reason: None,
                reason: None,
                created_at: now - AUTOMATION_INITIAL_DELAY_SECONDS - 5,
                updated_at: now - AUTOMATION_INITIAL_DELAY_SECONDS - 5,
            },
            None,
        )
        .await
        .unwrap();
    runtime
        .service
        .add_queued_message(
            &actor,
            MessageQueueAddRequest {
                session_id: session_id.into(),
                input: AgentUserInput {
                    content: vec![AgentUserContent::Text {
                        text: "queued user message".into(),
                    }],
                },
            },
        )
        .await
        .unwrap();

    turn1_release.notify_one();
    let history_req = || SessionHistoryRequest {
        passive: false,
        session_id: session_id.into(),
        cursor: None,
        limit: Some(20),
        sort: None,
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let active = runtime
                .service
                .get_active_turn(&actor, session_id)
                .await
                .unwrap()
                .active_turn;
            let history = runtime
                .service
                .get_session_history(&actor, history_req())
                .await
                .unwrap();
            if active.is_none() && history.data.len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;

    assert!(automation_store
        .goal("tui-due-goal")
        .await
        .unwrap()
        .latest_turn_id
        .is_none());
    let history = runtime
        .service
        .get_session_history(&actor, history_req())
        .await
        .unwrap();
    assert_eq!(history.data.len(), 2);
    for turn in &history.data {
        assert!(exec_store
            .turn_automation_origin(&turn.identity)
            .await
            .unwrap()
            .is_none());
    }
    upstream.abort();
    let _ = upstream.await;
    shutdown_runtime(runtime).await;
}

#[tokio::test]
async fn desktop_background_reconciliation_settles_orphaned_session_after_tui_lock_drops() {
    use talos_error::SessionOwnerKind;
    use talos_types::{AgentProviderKind, AgentUserContent, AgentUserInput};

    let home = tempfile::tempdir().unwrap();
    let db = home.path().join("product.sqlite");
    let config = test_runtime_config(
        home.path(),
        &db.to_string_lossy(),
        Some("http://127.0.0.1:1/v1"),
    );
    let session_id = "handoff-e2e";
    let actor = talos_service::Actor::auth_disabled();

    let tui = build_runtime(
        config.clone(),
        SessionOwnerKind::Tui,
        crate::LocalProduct::Tui,
    )
    .await;
    let tui_lease = tui
        .execution_host
        .as_ref()
        .unwrap()
        .session_owner()
        .pin(session_id)
        .unwrap();
    let desktop = build_runtime(
        config.clone(),
        SessionOwnerKind::Desktop,
        crate::LocalProduct::Desktop,
    )
    .await;

    let record = talos_store::session::SessionRecord {
        session_kind: talos_types::SessionKind::Standard,
        id: session_id.into(),
        provider_kind: AgentProviderKind::Kernel,
        bound_agent_id: None,
        tree_root_session_id: None,
        workspace_id: "default".into(),
        title: talos_types::DEFAULT_SESSION_TITLE.into(),
        user_id: actor.user_id.clone(),
        source_type: talos_types::talos::SessionSourceType::System,
        source_provider: talos_types::talos::SessionSourceProvider::Http,
        environment: None,
        created_at: 1,
        last_activity: 1,
        message_count: 0,
        latest_turn_seq: 0,
        usage: Default::default(),
        conf: talos_types::SessionConf {
            model_selection: Some(
                talos_types::resolve_default_model_selection(&config.llm).unwrap(),
            ),
            ..Default::default()
        },
        project_id: None,
        current_directory: None,
        pinned: false,
    };
    desktop
        .session_store
        .insert_session_record(&record)
        .await
        .unwrap();

    let exec_store = desktop.execution.as_ref().unwrap().execution_store();
    let scope = agent_protocol::AgentSessionContext::from_saved_ids(
        talos_types::SessionKind::Standard,
        AgentProviderKind::Kernel,
        None,
        session_id.into(),
        "default".into(),
        actor.user_id.clone(),
    );
    let id = talos_agent_api::AgentTurnRef::new(session_id, "tui-turn-1");
    let mut ctx = agent_protocol::AgentContext {
        tree_identity: talos_types::SessionTreeIdentity::Primary,
        history_cursor: Some(Default::default()),
        session: scope.clone(),
        turn_id: id.turn_id.clone(),
        project_id: None,
        working_directory: None,
        environment: None,
        model: None,
        model_selection: talos_types::ModelSelection::without_reasoning(talos_types::ModelRef {
            provider: "anthropic".into(),
            id: "claude-sonnet-4-5".into(),
        }),
        permission_mode: None,
    };
    let input = agent_protocol::completed_agent_user_input(
        &id.turn_id,
        "msg-tui-1",
        AgentUserInput {
            content: vec![AgentUserContent::Text {
                text: "from tui".into(),
            }],
        },
        1_700_000_000,
    )
    .unwrap();
    let start_ev = talos_agent_api::AgentEvent {
        identity: id.clone(),
        sequence: 1,
        occurred_at: 1_700_000_000,
        payload: talos_agent_api::AgentEventPayload::TurnStarted(
            talos_agent_api::AgentTurnStarted {},
        ),
    };
    let mut reducer = agent_protocol::AgentEventReducer::new(id.clone());
    reducer.apply(start_ev.clone()).unwrap();
    let cmd = agent_protocol::AgentExecutionCommand::Run {
        params: Box::new(agent_protocol::AgentRunParams {
            child_start: None,
            agent_origin: None,
            session_input: None,
            context: ctx.clone(),
            input,
            subagent_limit: None,
            command: None,
            automation_origin: None,
            intent: agent_protocol::AgentRunIntent::Start,
        }),
    };
    ctx.turn_id.clear();
    exec_store
        .admit(&scope, &cmd, vec![start_ev], &reducer.checkpoint())
        .await
        .unwrap();
    let done_ev = talos_agent_api::AgentEvent {
        identity: id,
        sequence: reducer.next_sequence(),
        occurred_at: 1_700_000_001,
        payload: talos_agent_api::AgentEventPayload::TurnCompleted(
            talos_agent_api::AgentTurnCompleted {
                stop_reason: talos_agent_api::AgentStopReason::EndTurn,
            },
        ),
    };
    reducer.apply(done_ev.clone()).unwrap();
    exec_store
        .append(
            &scope,
            vec![done_ev],
            &reducer.checkpoint(),
            Some(agent_protocol::AgentExecutionSettlement::Finished {
                missing_registration: None,
                metrics: talos_agent_api::AgentRunMetrics {
                    usage: talos_types::TokenUsage {
                        input_tokens: 2,
                        output_tokens: 3,
                        total_tokens: 5,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                memory_usage: vec![],
            }),
        )
        .await
        .unwrap();

    // While TUI holds the lock, Desktop skips it; once TUI drops it, background pass settles it.
    tokio::time::sleep(Duration::from_millis(1_300)).await;
    assert!(exec_store
        .session_needs_reconciliation(session_id)
        .await
        .unwrap());
    drop(tui_lease);
    shutdown_runtime(tui).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while exec_store
            .session_needs_reconciliation(session_id)
            .await
            .unwrap()
        {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("Desktop periodic background reconciliation must settle orphaned session");
    shutdown_runtime(desktop).await;
}
