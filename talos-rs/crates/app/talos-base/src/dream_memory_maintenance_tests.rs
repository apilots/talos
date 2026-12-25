use super::*;
use async_trait::async_trait;
use opendal::{services::Memory, Operator};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use talos_agent_api::{
    AgentEvent, AgentEventPayload, AgentMessage, AgentMessageBlock, AgentMessageBlockCompleted,
    AgentMessageBlockContent, AgentMessageBlockStarted, AgentMessageBlockStatus, AgentMessageRole,
    AgentMessageStarted, AgentMessageStatus, AgentStopReason, AgentTurnCompleted, AgentTurnRef,
    AgentTurnStarted,
};
use talos_auth::{AuthService, OpenModeUserService, RequestIdentity};
use talos_memory::{
    DreamMemoryDate, DreamMemoryDocument, DreamMemoryDocumentContext, DreamMemoryProvenance,
    MemoryScope, MemoryTimezone, MemoryUserId, UserWorkspaceMemoryEntry,
    UserWorkspaceMemorySection,
};
use talos_storage::SqliteStorage;
use talos_store::file::SqliteFileStore;

use talos_store::project::SqliteProjectStore;
use talos_store::session::{SessionRecord, SqliteSessionStore};

use talos_types::talos::{SessionSourceProvider, SessionSourceType};

use talos_types::{ModelRef, ModelSelection, SessionConf, TalosConfig};

#[derive(Clone)]
struct TestModel {
    responses: Arc<Mutex<VecDeque<String>>>,
    requests: Arc<Mutex<Vec<serde_json::Value>>>,
}

async fn model_completion(
    axum::extract::State(model): axum::extract::State<TestModel>,
    headers: axum::http::HeaderMap,
    axum::Json(request): axum::Json<serde_json::Value>,
) -> axum::Json<serde_json::Value> {
    assert_eq!(
        headers.get("authorization").unwrap(),
        "Bearer execution-only-credential"
    );
    model.requests.lock().unwrap().push(request);
    let content = model
        .responses
        .lock()
        .unwrap()
        .pop_front()
        .expect("queued model response");
    axum::Json(serde_json::json!({
        "id":"execution-dream", "object":"chat.completion", "created":1, "model":"execution-inner",
        "choices":[{"index":0,"message":{"role":"assistant","content":content},"finish_reason":"stop"}],
        "usage":{"prompt_tokens":2,"completion_tokens":1,"total_tokens":3}
    }))
}

struct TestAuthService;

#[async_trait]
impl AuthService for TestAuthService {
    async fn logout(&self, _actor: &RequestIdentity) -> TalosResult<()> {
        Ok(())
    }

    async fn verify_access_token(&self, _token: &str) -> TalosResult<RequestIdentity> {
        Ok(RequestIdentity::auth_disabled())
    }
}

#[tokio::test]
async fn dream_maintenance_uses_bound_execution_policy_for_two_user_scopes() {
    let workspace = tempfile::tempdir().expect("Execution workspace");
    let server_workspace = tempfile::tempdir().expect("Server workspace");
    let mut config =
        TalosConfig::default().with_workspace_definition(talos_config::WorkspaceDefinition::new(
            talos_config::DEFAULT_WORKSPACE_ID,
            server_workspace.path().to_path_buf(),
        ));
    let mut agent_kernel = config.agent.kernel.clone();
    agent_kernel.timezone = "Pacific/Kiritimati".to_string();
    config.agent.agents = vec![talos_config::AgentDefinitionConfig {
        conversation_session_id: None,
        revision: 1,
        workspace_scope: Default::default(),
        id: "dream-agent".to_string(),
        name: "Dream Agent".to_string(),
        enabled: true,
        description: None,
        provider: Some(talos_config::AgentProviderConfig::Kernel {
            kernel: Box::new(agent_kernel.clone()),
        }),
    }];
    config.llm.provider = "anthropic".to_string();
    config.llm.model = "default-maintenance-model".to_string();
    config.llm.anthropic.models = vec![
        talos_config::ProviderModelConfig {
            name: "Default maintenance model".to_string(),
            context_window: 32_768,
            ..talos_config::ProviderModelConfig::new(config.llm.model.clone())
        },
        talos_config::ProviderModelConfig {
            name: "Inner maintenance model".to_string(),
            context_window: 32_768,
            ..talos_config::ProviderModelConfig::new("inner-maintenance-model")
        },
    ];
    config.agent.inner_model = Some(ModelRef {
        provider: "anthropic".to_string(),
        id: "inner-maintenance-model".to_string(),
    });
    let storage = Arc::new(SqliteStorage::new(":memory:").await.expect("storage"));
    let migration_dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite");
    talos_store::migration::run_migrations(storage.pool(), &migration_dir)
        .await
        .expect("test migrations should run");
    let sessions = Arc::new(
        SqliteSessionStore::new(storage.clone())
            .await
            .expect("session store"),
    );
    let mut source_events = BTreeMap::new();
    for (session_id, user_id, last_activity) in [("s1", "u1", 2), ("s2", "u2", 1)] {
        let mut record = session_record(session_id, user_id, last_activity);
        record.workspace_id = "execution-only".into();
        if session_id == "s2" {
            record.conf.model_selection = None;
        }
        sessions
            .insert_session_record(&record)
            .await
            .expect("insert session");
        source_events.insert(
            session_id.to_string(),
            completed_history_events(
                session_id,
                &format!("turn-{session_id}"),
                &format!("message-{session_id}"),
                &format!("remember {user_id}"),
            ),
        );
    }
    let model = TestModel {
        responses: Arc::new(Mutex::new(VecDeque::from([
            candidate_response("first"),
            candidate_response("second"),
            candidate_response("failed-metrics"),
            "invalid formation".into(),
        ]))),
        requests: Default::default(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let app = axum::Router::new()
        .route("/chat/completions", axum::routing::post(model_completion))
        .with_state(model.clone());
    let model_server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    use talos_store::node::NodeStore;
    let node_store = Arc::new(talos_store::node::SqliteNodeStore::new(&storage));
    let nodes = talos_service::NodeAccess::computer(
        node_store
            .upsert_local(
                talos_types::NodeStatus::Enabled,
                chrono::Utc::now().timestamp(),
            )
            .await
            .unwrap()
            .into_info(),
        Arc::new(agent_protocol::KeyedLocks::default()),
    );
    let project_store = Arc::new(
        SqliteProjectStore::new(storage.clone())
            .await
            .expect("project store"),
    );
    let file_store = Arc::new(SqliteFileStore::new(&storage));
    let file_operator = Operator::new(Memory::default())
        .expect("memory file operator")
        .finish();
    let file_service = Arc::new(
        talos_service::file::FileService::new(
            file_store,
            BTreeMap::from([("local".to_string(), file_operator)]),
            config.storage.files.clone(),
            std::env::temp_dir().join("talos-test-uploads"),
        )
        .expect("file service"),
    );
    let runtime_home = tempfile::tempdir().unwrap();
    let mut exec_config =
        config
            .clone()
            .with_workspace_definition(talos_config::WorkspaceDefinition::new(
                "execution-only",
                workspace.path(),
            ));
    exec_config.agent.kernel.timezone = agent_kernel.timezone.clone();
    exec_config.llm = serde_json::from_value(serde_json::json!({
        "provider":"execution-local", "model":"execution-default", "custom_providers":{
            "execution-local":{"name":"Execution local model","protocol":"chat","base_url":endpoint,"api_key":"execution-only-credential",
            "models":[{"id":"execution-default"},{"id":"execution-inner"}]}
        }
    })).unwrap();
    exec_config.agent.inner_model = Some(ModelRef {
        provider: "execution-local".into(),
        id: "execution-inner".into(),
    });
    config.llm.anthropic.api_key = None;
    config.llm.anthropic.base_url = Some("http://127.0.0.1:9".into());
    // The control plane need not instantiate the Agent that owns this Session.
    config.agent.agents.clear();
    config.agent.kernel.timezone = "Pacific/Honolulu".into();
    let execution = crate::assembly::ExecutionRuntime::build_with_browser_host(
        exec_config
            .clone()
            .with_runtime_paths(talos_config::TalosPaths::from_home(
                runtime_home.path().to_path_buf(),
            )),
        crate::assembly::SessionResources {
            attachment_reader: file_service.clone(),
            tool_image_store: talos_service::file::InvocationFiles::for_execution(
                file_service.clone(),
            ),
            session_owner: None,
        },
        talos_types::BrowserHostKind::Native,
        None,
        crate::llm_provider::llm_provider_factory(),
    )
    .await
    .unwrap();
    execution.use_local_resources({
        let sessions = sessions.clone();
        let files = file_service.clone();
        move |context| {
            let sessions = sessions.clone();
            let files = files.clone();
            Box::pin(async move {
                crate::agent_resource_authorization::authorize_local_session(
                    sessions.as_ref(),
                    &context,
                )
                .await?;
                Ok(crate::assembly::SessionResources {
                    attachment_reader: files.clone(),
                    tool_image_store: talos_service::file::InvocationFiles::for_execution(files),
                    session_owner: None,
                })
            })
        }
    });
    for (session_id, user) in [("s1", "u1"), ("s2", "u2")] {
        seed_execution_turn(
            &execution,
            sessions.as_ref(),
            &exec_config,
            session_id,
            user,
            &format!("turn-{session_id}"),
            source_events.remove(session_id).unwrap(),
        )
        .await;
    }
    let execution_host = execution
        .start(talos_error::SessionOwnerKind::Server)
        .await
        .unwrap();
    let capabilities = execution
        .execution_capabilities(&execution_host, "11111111-1111-4111-8111-111111111111")
        .unwrap();
    let auth = Arc::new(TestAuthService);
    let service = Arc::new(talos_service::TalosService::with_execution_capabilities(
        nodes,
        sessions.clone(),
        project_store,
        Arc::new(talos_service::TimelineEventService::new()),
        config.clone(),
        auth,
        Arc::new(OpenModeUserService),
        capabilities,
    ));
    let maintenance = DreamMemoryMaintenance::new(
        sessions.clone(),
        service.clone(),
        DreamMemoryMaintenanceConfig {
            batch_size: 1,
            max_batches: 1,
            ..DreamMemoryMaintenanceConfig::default()
        },
    );

    // Each scheduled run has room for just one of the two bindings.
    for _ in 0..2 {
        assert_eq!(
            maintenance.clone().run().await.expect("daily maintenance"),
            DreamMemoryMaintenanceReport {
                processed_sessions: 1,
                failed_sessions: 0,
            }
        );
    }
    assert!(!dream_state(&execution, &exec_config, "s1", "u1").await.1);
    assert!(!dream_state(&execution, &exec_config, "s2", "u2").await.1);
    for user_id in ["u1", "u2"] {
        let user_workspace = workspace.path().join(user_id);
        assert!(
            !user_workspace.join("MEMORY.md").exists(),
            "Dream Memory maintenance must not create User Workspace Memory"
        );
        let content = std::fs::read_to_string(user_workspace.join("memory/2026-07-17.md"))
            .expect("read formed Dream Memory");
        assert!(content.contains("by: provider/kernel"));
        assert!(!content.contains("talos-agent/kernel"));
        assert!(!content.contains("talos-agent/default"));
        let context = DreamMemoryDocumentContext::new(
            MemoryUserId::parse(user_id).expect("user id"),
            DreamMemoryDate::parse("2026-07-17").expect("date"),
            MemoryTimezone::new(
                talos_config::parse_timezone(&agent_kernel.timezone).expect("timezone"),
            ),
        );
        let document =
            DreamMemoryDocument::parse(context, &content).expect("canonical Dream Memory");
        assert_eq!(document.entries().len(), 1);
        assert!(matches!(
            document.entries()[0].provenance(),
            DreamMemoryProvenance::Generated { .. }
        ));

        let workspace_memory = talos_service::workspace::UserWorkspaceMemoryService::new();
        let entry = UserWorkspaceMemoryEntry::builder()
            .key("user-note")
            .section(UserWorkspaceMemorySection::KeyKnowledge)
            .title("User note")
            .kind(talos_types::MemoryKind::Fact)
            .summary("User authored workspace memory")
            .build()
            .unwrap();
        let snapshot = workspace_memory
            .upsert_entry(
                &MemoryScope {
                    workspace_id: "execution-only".into(),
                    user_id: user_id.into(),
                    workspace_root: user_workspace.clone(),
                },
                entry,
            )
            .await
            .expect("user workspace memory upsert");
        let memory_md = snapshot.raw_content();
        assert!(memory_md.contains(&format!("by: user:{user_id}")));
        assert!(!memory_md.contains("talos-agent/"));
        std::fs::remove_file(user_workspace.join("MEMORY.md")).unwrap();
    }

    assert_eq!(
        std::fs::read_dir(server_workspace.path()).unwrap().count(),
        0,
        "Dream must not resolve or write the Server workspace"
    );
    let second_report = maintenance.run().await.expect("second daily maintenance");

    assert_eq!(
        second_report,
        DreamMemoryMaintenanceReport {
            processed_sessions: 0,
            failed_sessions: 0,
        }
    );
    let requested_models = model
        .requests
        .lock()
        .unwrap()
        .iter()
        .map(|request| request["model"].as_str().unwrap().to_string())
        .collect::<Vec<_>>();
    assert_eq!(requested_models, vec!["execution-inner", "execution-inner"]);
    let expected_inner_model = ModelRef {
        provider: "execution-local".into(),
        id: "execution-inner".into(),
    };
    let execution_pool = sqlx::SqlitePool::connect_with(
        sqlx::sqlite::SqliteConnectOptions::new()
            .filename(runtime_home.path().join("data/talos.db")),
    )
    .await
    .unwrap();
    let usage_models: Vec<(String, String)> =
        sqlx::query_as("SELECT model_provider,model_id FROM turn_usage WHERE usage_kind='dream'")
            .fetch_all(&execution_pool)
            .await
            .unwrap();
    assert_eq!(usage_models.len(), 2);
    assert!(usage_models
        .iter()
        .all(|(provider, id)| provider == &expected_inner_model.provider
            && id == &expected_inner_model.id));

    let u1_workspace = workspace.path().join("u1");
    let memory_path = u1_workspace.join("MEMORY.md");
    seed_execution_turn(
        &execution,
        sessions.as_ref(),
        &exec_config,
        "s1",
        "u1",
        "turn-s1-2",
        completed_history_events(
            "s1",
            "turn-s1-2",
            "message-s1-2",
            "remember failure invariant",
        ),
    )
    .await;
    let cursor_before_failure = dream_state(&execution, &exec_config, "s1", "u1").await.0;
    let record_before_failure = sessions
        .get_session_record("s1")
        .await
        .expect("load session")
        .expect("session record");
    sqlx::query("CREATE TRIGGER fail_dream_usage BEFORE INSERT ON turn_usage WHEN NEW.usage_kind='dream' BEGIN SELECT RAISE(ABORT,'injected execution usage failure'); END")
        .execute(&execution_pool).await.unwrap();

    maintenance
        .process_session(record_before_failure.clone())
        .await
        .expect_err("Dream Memory must fail when usage recording fails");
    assert_eq!(
        dream_state(&execution, &exec_config, "s1", "u1").await.0,
        cursor_before_failure
    );
    assert!(dream_state(&execution, &exec_config, "s1", "u1").await.1);
    assert_eq!(model.requests.lock().unwrap().len(), 3);
    sqlx::query("DROP TRIGGER fail_dream_usage")
        .execute(&execution_pool)
        .await
        .unwrap();
    assert!(maintenance
        .process_session(record_before_failure.clone())
        .await
        .unwrap());
    assert_eq!(
        model.requests.lock().unwrap().len(),
        3,
        "retry must replay execution usage without another model call"
    );
    assert!(!maintenance
        .process_session(record_before_failure)
        .await
        .unwrap());
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM turn_usage WHERE usage_kind='dream'")
            .fetch_one(&execution_pool)
            .await
            .unwrap(),
        3,
        "consumed execution usage must not be charged again"
    );
    let pending_cursor = dream_state(&execution, &exec_config, "s1", "u1").await.0;
    seed_execution_turn(
        &execution,
        sessions.as_ref(),
        &exec_config,
        "s1",
        "u1",
        "turn-invalid",
        completed_history_events(
            "s1",
            "turn-invalid",
            "message-invalid",
            "invalid formation fixture",
        ),
    )
    .await;
    let record = sessions.get_session_record("s1").await.unwrap().unwrap();
    let error = maintenance.process_session(record).await.unwrap_err();
    assert!(error.is_code(talos_error::ErrorCode::InternalError));
    assert_ne!(
        dream_state(&execution, &exec_config, "s1", "u1").await.0,
        pending_cursor
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM turn_usage WHERE usage_kind='dream'")
            .fetch_one(&execution_pool)
            .await
            .unwrap(),
        4,
        "paid model usage survives formation failure"
    );
    let mut empty = session_record("empty-session", "u1", 0);
    empty.message_count = 0;
    empty.workspace_id = "execution-only".into();
    sessions.insert_session_record(&empty).await.unwrap();
    let empty = sessions
        .get_session_record(&empty.id)
        .await
        .unwrap()
        .unwrap();
    assert!(!maintenance.process_session(empty).await.unwrap());
    assert!(!dream_state(&execution, &exec_config, "s2", "u2").await.1);
    // Reuse the same real execution/model fixture for the migrated title path.
    let context = agent_protocol::AgentSessionContext {
        definition: None,
        provider_kind: talos_types::AgentProviderKind::Kernel,
        bound_agent_id: None,
        session_id: "s1".into(),
        workspace: exec_config
            .resolve_workspace("execution-only", "u1")
            .unwrap(),
    };
    let title = agent_protocol::AgentSessionTitleParams {
        session: context,
        identity: AgentTurnRef::new("s1", "turn-s1"),
        mode: agent_protocol::AgentSessionTitleMode::Generate,
    };
    model
        .responses
        .lock()
        .unwrap()
        .extend(["Execution-owned title".into(), "  ".into()]);
    let requests_before_title = model.requests.lock().unwrap().len();
    sqlx::query("CREATE TRIGGER fail_title_usage BEFORE INSERT ON turn_usage WHEN NEW.usage_kind='title' BEGIN SELECT RAISE(ABORT,'injected execution title usage failure'); END")
        .execute(&execution_pool).await.unwrap();
    maintenance
        .service
        .generate_session_title(title.clone())
        .await
        .expect_err("paid title stays retained when local accounting fails");
    assert_eq!(
        model.requests.lock().unwrap().len(),
        requests_before_title + 1
    );
    sqlx::query("DROP TRIGGER fail_title_usage")
        .execute(&execution_pool)
        .await
        .unwrap();
    let (generated, replayed) = tokio::join!(
        maintenance.service.generate_session_title(title.clone()),
        maintenance.service.generate_session_title(title.clone())
    );
    let generated = generated.unwrap().unwrap();
    assert_eq!(replayed.unwrap().as_ref(), Some(&generated));
    assert_eq!(
        generated.outcome,
        agent_protocol::AgentSessionTitleOutcome::Generated {
            title: "Execution-owned title".into(),
        }
    );
    assert_eq!(
        generated.model_usage.as_ref().unwrap().model_ref,
        expected_inner_model
    );
    let requests_after_title = model.requests.lock().unwrap().len();
    assert_eq!(requests_after_title, requests_before_title + 1);
    assert_eq!(
        maintenance
            .service
            .generate_session_title(title.clone())
            .await
            .unwrap(),
        Some(generated)
    );
    assert_eq!(model.requests.lock().unwrap().len(), requests_after_title);
    // The successful title already settled s1. Exercise malformed paid title
    // replay on the other completed Session, which still needs its first title.
    let failed_context = agent_protocol::AgentSessionContext {
        definition: None,
        provider_kind: talos_types::AgentProviderKind::Kernel,
        bound_agent_id: None,
        session_id: "s2".into(),
        workspace: exec_config
            .resolve_workspace("execution-only", "u2")
            .unwrap(),
    };
    let failed_params = agent_protocol::AgentSessionTitleParams {
        session: failed_context,
        identity: AgentTurnRef::new("s2", "turn-s2"),
        mode: agent_protocol::AgentSessionTitleMode::Generate,
    };
    let failed = maintenance
        .service
        .generate_session_title(failed_params.clone())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        maintenance
            .service
            .generate_session_title(failed_params)
            .await
            .unwrap(),
        Some(failed.clone()),
        "Malformed paid title replay must retain the original execution result"
    );
    assert_eq!(
        model.requests.lock().unwrap().len(),
        requests_after_title + 1
    );
    assert!(matches!(
        failed.outcome,
        agent_protocol::AgentSessionTitleOutcome::Failed { .. }
    ));
    assert!(
        failed.model_usage.is_some(),
        "Paid malformed title usage must remain replayable"
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM turn_usage WHERE usage_kind='title'")
            .fetch_one(&execution_pool)
            .await
            .unwrap(),
        2,
        "successful and malformed paid titles are each charged once"
    );
    model_server.abort();

    assert!(
        !memory_path.exists(),
        "Dream Memory maintenance failure must not create User Workspace Memory"
    );
}

fn completed_history_events(
    session_id: &str,
    turn_id: &str,
    message_id: &str,
    text: &str,
) -> Vec<AgentEvent> {
    let occurred_at = 1_784_251_800;
    let identity = AgentTurnRef::new(session_id, turn_id);
    let completed_block = AgentMessageBlock {
        block_id: format!("{message_id}-block"),
        status: AgentMessageBlockStatus::Completed,
        content: AgentMessageBlockContent::UserContent(talos_agent_api::AgentUserContent::Text {
            text: text.to_string(),
        }),
        started_at: occurred_at,
        completed_at: Some(occurred_at + 1),
    };
    let completed_message = AgentMessage {
        message_id: message_id.to_string(),
        turn_id: turn_id.to_string(),
        role: AgentMessageRole::User,
        status: AgentMessageStatus::Completed,
        blocks: vec![completed_block.clone()],
        created_at: occurred_at,
        completed_at: Some(occurred_at + 1),
    };
    let mut started_message = completed_message.clone();
    started_message.status = AgentMessageStatus::InProgress;
    started_message.blocks.clear();
    started_message.completed_at = None;
    let mut started_block = completed_block.clone();
    started_block.status = AgentMessageBlockStatus::Running;
    started_block.completed_at = None;
    let mut events = vec![
        AgentEvent {
            identity: identity.clone(),
            sequence: 1,
            occurred_at,
            payload: AgentEventPayload::TurnStarted(AgentTurnStarted {}),
        },
        AgentEvent {
            identity: identity.clone(),
            sequence: 2,
            occurred_at,
            payload: AgentEventPayload::MessageStarted(AgentMessageStarted {
                message: started_message,
            }),
        },
        AgentEvent {
            identity: identity.clone(),
            sequence: 3,
            occurred_at,
            payload: AgentEventPayload::MessageBlockStarted(AgentMessageBlockStarted {
                message_id: message_id.to_string(),
                block: started_block,
            }),
        },
        AgentEvent {
            identity: identity.clone(),
            sequence: 4,
            occurred_at: occurred_at + 1,
            payload: AgentEventPayload::MessageBlockCompleted(AgentMessageBlockCompleted {
                message_id: message_id.to_string(),
                block: completed_block,
            }),
        },
        AgentEvent {
            identity: identity.clone(),
            sequence: 5,
            occurred_at: occurred_at + 1,
            payload: AgentEventPayload::MessageCompleted(completed_message),
        },
    ];
    events.push(AgentEvent {
        identity,
        sequence: events.last().unwrap().sequence + 1,
        occurred_at: occurred_at + 2,
        payload: AgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason: AgentStopReason::EndTurn,
        }),
    });
    events
}

fn session_record(session_id: &str, user_id: &str, last_activity: u64) -> SessionRecord {
    SessionRecord {
        session_kind: talos_types::SessionKind::Standard,
        id: session_id.to_string(),
        provider_kind: talos_types::AgentProviderKind::Kernel,
        bound_agent_id: None,
        tree_root_session_id: None,
        workspace_id: "default".to_string(),
        title: "Memory test".to_string(),
        user_id: user_id.to_string(),
        source_type: SessionSourceType::System,
        source_provider: SessionSourceProvider::System,
        environment: None,
        created_at: 1,
        last_activity,
        message_count: 1,
        latest_turn_seq: 0,
        usage: talos_types::SessionUsage::default(),
        conf: SessionConf {
            model_selection: Some(ModelSelection::without_reasoning(ModelRef {
                provider: "test".to_string(),
                id: "test-model".to_string(),
            })),
            ..SessionConf::default()
        },
        project_id: None,
        current_directory: None,
        pinned: false,
    }
}

fn candidate_response(title: &str) -> String {
    format!(
        r#"{{"mode":"maintenance","memory_candidates":[{{"title":"{title}","body":"durable memory","kind":"fact","importance":"high"}}]}}"#
    )
}

async fn seed_execution_turn(
    execution: &crate::assembly::ExecutionRuntime,
    _product: &SqliteSessionStore,
    config: &TalosConfig,
    session_id: &str,
    user_id: &str,
    turn_id: &str,
    events: Vec<AgentEvent>,
) {
    let identity = AgentTurnRef::new(session_id, turn_id);
    let input = events
        .iter()
        .find_map(|event| match &event.payload {
            AgentEventPayload::MessageCompleted(message) => Some(message.clone()),
            _ => None,
        })
        .unwrap();
    let context = agent_protocol::AgentSessionContext {
        definition: None,
        provider_kind: talos_types::AgentProviderKind::Kernel,
        bound_agent_id: None,
        session_id: session_id.into(),
        workspace: config
            .resolve_workspace(&config.workspaces.default_workspace_id, user_id)
            .unwrap(),
    };
    let journal = execution.execution_store();
    journal
        .admit(
            &context,
            &agent_protocol::AgentExecutionCommand::Input {
                params: Box::new(agent_protocol::AgentInputParams {
                    session_input: None,
                    command: None,
                    provider_kind: talos_types::AgentProviderKind::Kernel,
                    bound_agent_id: None,
                    identity,
                    input: input.clone(),
                }),
            },
            vec![events[0].clone()],
            &agent_protocol::AgentRunCheckpoint {
                last_sequence: 1,
                messages: vec![],
                metrics: Default::default(),
            },
        )
        .await
        .unwrap();
    journal
        .append(
            &context,
            events[1..].to_vec(),
            &agent_protocol::AgentRunCheckpoint {
                last_sequence: events.last().unwrap().sequence,
                messages: vec![input],
                metrics: Default::default(),
            },
            Some(agent_protocol::AgentExecutionSettlement::Finished {
                missing_registration: None,
                memory_usage: vec![],
                metrics: Default::default(),
            }),
        )
        .await
        .unwrap();
    let page = journal
        .read_events(agent_protocol::AgentSessionEventsParams {
            session: context,
            after_cursor: None,
            limit: agent_protocol::MAX_EXECUTION_PAGE_EVENTS,
        })
        .await
        .unwrap();
    talos_store::test_fixtures::acknowledge(&journal, &page)
        .await
        .unwrap();
}

async fn dream_state(
    execution: &crate::assembly::ExecutionRuntime,
    config: &TalosConfig,
    session_id: &str,
    user_id: &str,
) -> (Option<agent_protocol::DreamMemoryCursor>, bool) {
    let context = agent_protocol::AgentSessionContext {
        definition: None,
        provider_kind: talos_types::AgentProviderKind::Kernel,
        bound_agent_id: None,
        session_id: session_id.into(),
        workspace: config.resolve_workspace("execution-only", user_id).unwrap(),
    };
    execution
        .execution_store()
        .dream_consumption(&context)
        .await
        .unwrap()
}
