use async_trait::async_trait;
use opendal::{services::Memory, Operator};
use std::collections::BTreeMap;
use std::sync::Arc;
use talos_agent_api::{
    AgentEvent, AgentEventPayload, AgentMessage, AgentMessageBlock, AgentMessageBlockCompleted,
    AgentMessageBlockContent, AgentMessageBlockStarted, AgentMessageBlockStatus, AgentMessageRole,
    AgentMessageStarted, AgentMessageStatus, AgentStopReason, AgentTurnCompleted, AgentTurnRef,
    AgentTurnStarted,
};
use talos_auth::{AuthService, OpenModeUserService, RequestIdentity};
use talos_config::DreamMemoryMaintenanceConfig;
use talos_error::TalosResult;
use talos_memory::{
    DreamMemoryDate, DreamMemoryDocument, DreamMemoryDocumentContext, DreamMemoryProvenance,
    MemoryScope, MemoryTimezone, MemoryUserId, UserWorkspaceMemoryEntry,
    UserWorkspaceMemorySection,
};
use talos_service::{DreamMemoryMaintenance, DreamMemoryMaintenanceReport};
use talos_storage::SqliteStorage;
use talos_store::file::SqliteFileStore;
use talos_store::session::SessionStore;

use talos_store::project::SqliteProjectStore;
use talos_store::session::{SessionRecord, SqliteSessionStore};

use talos_types::talos::{SessionSourceProvider, SessionSourceType};

use talos_types::{ModelRef, ModelSelection, SessionConf, TalosConfig};

fn dream_completion_response(content: &str) -> talos_llm_mock::MockResponse {
    talos_llm_mock::MockResponse::json(
        serde_json::json!({
            "id": "execution-dream",
            "object": "chat.completion",
            "created": 1,
            "model": "execution-inner",
            "choices": [{
                "index": 0,
                "message": {"role": "assistant", "content": content},
                "finish_reason": "stop"
            }],
            "usage": {"prompt_tokens": 2, "completion_tokens": 1, "total_tokens": 3}
        })
        .to_string(),
    )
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
    let original = tempfile::tempdir().expect("Admitted workspace");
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
    let model_server = talos_llm_mock::MockHttpServer::start(vec![
        dream_completion_response(&candidate_response("first")),
        dream_completion_response(&candidate_response("second")),
        dream_completion_response(&candidate_response("failed-metrics")),
        dream_completion_response(r#"[{"group":0,"action":"skip"}]"#),
        dream_completion_response(r#"[{"group":0,"action":"covered"}]"#),
        dream_completion_response(
            r#"[{"group":0,"action":"rewrite","summary":"Keep examples concise."}]"#,
        ),
        dream_completion_response("invalid formation"),
        dream_completion_response("Execution-owned title"),
        dream_completion_response("  "),
    ])
    .await;
    let endpoint = model_server.url();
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
                original.path(),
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
    execution.use_local_resources(talos_service::local_session_resources(
        sessions.clone(),
        file_service.clone(),
    ));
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
    let service = Arc::new(
        talos_service::TalosService::with_execution_capabilities(
            nodes,
            sessions.clone(),
            project_store,
            Arc::new(talos_service::TimelineEventService::new()),
            config.clone(),
            auth,
            Arc::new(OpenModeUserService),
            capabilities,
        )
        .unwrap(),
    );
    let maintenance = DreamMemoryMaintenance::new(
        service.clone(),
        DreamMemoryMaintenanceConfig {
            batch_size: 1,
            max_batches: 1,
            ..DreamMemoryMaintenanceConfig::default()
        },
    )
    .with_memory_service(execution.memory_service.clone());

    // Move after admission but before either Session has formed its first daily memory.
    // Keep exec_config at the original prefix for exact journal binding checks.
    let workspace = tempfile::tempdir().expect("Current execution workspace");
    execution.config().write().unwrap().workspaces.definitions[0].root_prefix =
        workspace.path().into();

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
        let previous = original.path().join(user_id);
        assert!(
            !previous.join("memory/2026-07-17.md").exists(),
            "Dream formation wrote to the previous workspace for {user_id}"
        );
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
    // An idle, caught-up Session still participates in scheduled maintenance
    // when its logical Workspace is reconfigured to a different local prefix.
    let relocated = tempfile::tempdir().unwrap();
    let relocated_scope = MemoryScope {
        workspace_id: "execution-only".into(),
        user_id: "u1".into(),
        workspace_root: relocated.path().join("u1"),
    };
    let old_daily_path = workspace.path().join("u1/memory/2026-07-17.md");
    let old_daily = std::fs::read(&old_daily_path).unwrap();
    let writer = execution.memory_service.workspace_memory();
    let completed = UserWorkspaceMemoryEntry::builder()
        .key("retire")
        .section(UserWorkspaceMemorySection::ActiveContext)
        .title("Completed work")
        .kind(talos_types::MemoryKind::Task)
        .summary("Finished")
        .status("completed")
        .build()
        .unwrap()
        .managed_by(talos_memory::WorkspaceMemoryOrigin::Tool);
    writer
        .create_entry(&relocated_scope, completed)
        .await
        .unwrap();
    execution.config().write().unwrap().workspaces.definitions[0].root_prefix =
        relocated.path().into();
    for _ in 0..2 {
        assert_eq!(
            maintenance.run().await.unwrap(),
            DreamMemoryMaintenanceReport::default()
        );
    }
    assert!(writer
        .get_entry(&relocated_scope, "retire")
        .await
        .unwrap()
        .is_none());
    assert_eq!(std::fs::read(old_daily_path).unwrap(), old_daily);
    execution.config().write().unwrap().workspaces.definitions[0].root_prefix =
        workspace.path().into();

    let requested_models = model_server
        .requests()
        .iter()
        .map(|(_, request)| request["model"].as_str().unwrap().to_string())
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
        .process_session(&record_before_failure.id)
        .await
        .expect_err("Dream Memory must fail when usage recording fails");
    assert_eq!(
        dream_state(&execution, &exec_config, "s1", "u1").await.0,
        cursor_before_failure
    );
    assert!(dream_state(&execution, &exec_config, "s1", "u1").await.1);
    assert_eq!(model_server.requests().len(), 3);
    sqlx::query("DROP TRIGGER fail_dream_usage")
        .execute(&execution_pool)
        .await
        .unwrap();
    assert!(maintenance
        .process_session(&record_before_failure.id)
        .await
        .unwrap());
    assert_eq!(
        model_server.requests().len(),
        3,
        "retry must replay execution usage without another model call"
    );
    assert!(!maintenance
        .process_session(&record_before_failure.id)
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
    // Both sessions are caught up. Only one user has cross-day candidates.
    let [old_path, new_path] = seed_cross_day_sources(&u1_workspace, &agent_kernel.timezone);
    for _ in 0..6 {
        assert_eq!(
            maintenance.run().await.unwrap(),
            DreamMemoryMaintenanceReport::default()
        );
    }
    let requests = model_server.requests();
    assert_eq!(
        requests.len(),
        5,
        "skip must not repeatedly bill or block the next project"
    );
    assert_eq!(requests[3].1["model"], "execution-inner");
    let first = requests[3].1["messages"].to_string();
    assert!(first.contains("separate-project"));
    assert!(!first.contains("temporary release channel"));
    let prompt = requests[4].1["messages"].to_string();
    assert!(prompt.contains("temporary release channel"));
    assert!(!prompt.contains("identical note"));
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM turn_usage WHERE usage_kind='dream'")
            .fetch_one(&execution_pool)
            .await
            .unwrap(),
        5
    );
    let old = std::fs::read_to_string(old_path).unwrap();
    let new = std::fs::read_to_string(new_path).unwrap();
    assert_eq!(old.matches("Archived:** true").count(), 2);
    assert_eq!(new.matches("Archived:** true").count(), 2);
    assert_eq!(new.matches("Archived:** false").count(), 3);
    assert_eq!(
        new.matches("temporary release channel is blue in staging")
            .count(),
        2
    );
    assert!(!new.contains("temporary release channel is blue."));

    // Scheduled cleanup runs below the high watermark, using the execution
    // provider and usage store. A second sweep has no work left.
    use talos_memory::{UserWorkspaceMemoryUpdate, UserWorkspaceMemoryWriter};
    let writer = execution.memory_service.workspace_memory();
    let scope = MemoryScope {
        workspace_id: "execution-only".into(),
        user_id: "u1".into(),
        workspace_root: u1_workspace.clone(),
    };
    for (key, summary) in [
        ("one", "Keep examples concise please."),
        ("two", "Keep examples concise."),
        ("protected", "Keep examples concise always."),
    ] {
        let mut entry = UserWorkspaceMemoryEntry::builder()
            .key(key)
            .section(UserWorkspaceMemorySection::InteractionGuidance)
            .title("Style")
            .kind(talos_types::MemoryKind::Preference)
            .summary(summary)
            .build()
            .unwrap();
        entry.permanent = key == "protected";
        writer
            .apply_in_session(
                &scope,
                "s1",
                UserWorkspaceMemoryUpdate::CreateEntry { entry },
            )
            .await
            .unwrap();
    }
    for _ in 0..4 {
        assert_eq!(
            maintenance.run().await.unwrap(),
            DreamMemoryMaintenanceReport::default()
        );
    }
    let requests = model_server.requests();
    assert_eq!(requests.len(), 6);
    assert_eq!(requests[5].1["model"], "execution-inner");
    let prompt = requests[5].1["messages"].to_string();
    assert!(prompt.contains("Keep examples concise please."));
    assert!(!prompt.contains("always"));
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM turn_usage WHERE usage_kind='memory'")
            .fetch_one(&execution_pool)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        writer
            .get_entry(&scope, "one")
            .await
            .unwrap()
            .unwrap()
            .summary,
        "Keep examples concise."
    );
    assert!(writer.get_entry(&scope, "two").await.unwrap().is_none());
    assert!(
        writer
            .get_entry(&scope, "protected")
            .await
            .unwrap()
            .unwrap()
            .permanent
    );
    std::fs::remove_file(&memory_path).unwrap();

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
    let error = maintenance.process_session(&record.id).await.unwrap_err();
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
        6,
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
    assert!(!maintenance.process_session(&empty.id).await.unwrap());
    assert!(!dream_state(&execution, &exec_config, "s2", "u2").await.1);
    // A native Session must be skipped before resolving its environment, memory or model.
    let calls = model_server.requests().len();
    let mut native = session_record("native-session", "u1", 0);
    native.provider_kind = talos_types::AgentProviderKind::Codex;
    native.workspace_id = "unavailable-native-workspace".into();
    sessions.insert_session_record(&native).await.unwrap();
    assert!(!maintenance.process_session(&native.id).await.unwrap());
    assert_eq!(model_server.requests().len(), calls);
    // Reuse the same real execution/model fixture for the migrated title path.
    let context = agent_protocol::AgentSessionContext {
        session_kind: talos_types::SessionKind::Standard,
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
    let requests_before_title = model_server.requests().len();
    sqlx::query("CREATE TRIGGER fail_title_usage BEFORE INSERT ON turn_usage WHEN NEW.usage_kind='title' BEGIN SELECT RAISE(ABORT,'injected execution title usage failure'); END")
        .execute(&execution_pool).await.unwrap();
    service
        .generate_session_title(title.clone())
        .await
        .expect_err("paid title stays retained when local accounting fails");
    assert_eq!(model_server.requests().len(), requests_before_title + 1);
    sqlx::query("DROP TRIGGER fail_title_usage")
        .execute(&execution_pool)
        .await
        .unwrap();
    let (generated, replayed) = tokio::join!(
        service.generate_session_title(title.clone()),
        service.generate_session_title(title.clone())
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
    let requests_after_title = model_server.requests().len();
    assert_eq!(requests_after_title, requests_before_title + 1);
    assert_eq!(
        service.generate_session_title(title.clone()).await.unwrap(),
        Some(generated)
    );
    assert_eq!(model_server.requests().len(), requests_after_title);
    // The successful title already settled s1. Exercise malformed paid title
    // replay on the other completed Session, which still needs its first title.
    let failed_context = agent_protocol::AgentSessionContext {
        session_kind: talos_types::SessionKind::Standard,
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
    let failed = service
        .generate_session_title(failed_params.clone())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        service.generate_session_title(failed_params).await.unwrap(),
        Some(failed.clone()),
        "Malformed paid title replay must retain the original execution result"
    );
    assert_eq!(model_server.requests().len(), requests_after_title + 1);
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
    let recorded_requests = model_server.requests();
    assert_eq!(recorded_requests.len(), 9);
    for (headers, _) in &recorded_requests {
        let request_line = headers.lines().next().unwrap_or_default();
        assert!(
            request_line.starts_with("POST /chat/completions "),
            "unexpected request line: {request_line}"
        );
        let auth_matches = headers.lines().skip(1).any(|line| {
            line.split_once(':').is_some_and(|(name, value)| {
                name.trim().eq_ignore_ascii_case("authorization")
                    && value.trim() == "Bearer execution-only-credential"
            })
        });
        assert!(auth_matches, "missing or mismatched authorization header");
    }
    drop(model_server);

    assert!(
        !memory_path.exists(),
        "Dream Memory maintenance failure must not create User Workspace Memory"
    );
}

fn seed_cross_day_sources(root: &std::path::Path, timezone: &str) -> [std::path::PathBuf; 2] {
    use talos_memory::{MemoryCandidate, MemoryProducer, MemoryWriteBatch};
    let candidate = |body: &str| MemoryCandidate {
        ttl_seconds: std::num::NonZeroU64::new(3_000_000_000),
        title: "Channel".into(),
        body: body.into(),
        kind: talos_types::MemoryKind::Fact,
        importance: talos_types::MemoryImportance::Normal,
    };
    let timezone = talos_config::parse_timezone(timezone).unwrap();
    let today = chrono::Utc::now().with_timezone(&timezone).date_naive();
    // One historical source and one recent observation. Keep the fixed
    // formation fixture above intact even when running on its anniversary.
    [
        (32, "temporary release channel is blue."),
        (1, "temporary release channel is blue in staging"),
    ]
    .map(|(offset, body)| {
        let mut day = today - chrono::Duration::days(offset);
        if root.join(format!("memory/{day}.md")).exists() {
            day = day.pred_opt().unwrap();
        }
        let date = day.to_string();
        let time = day
            .and_hms_opt(12, 0, 0)
            .unwrap()
            .and_local_timezone(timezone)
            .unwrap()
            .timestamp();
        let context = DreamMemoryDocumentContext::new(
            MemoryUserId::parse("u1").unwrap(),
            DreamMemoryDate::parse(&date).unwrap(),
            MemoryTimezone::new(timezone),
        );
        let mut doc = DreamMemoryDocument::new(
            context,
            MemoryProducer::Provider(talos_types::AgentProviderKind::Kernel),
            time,
        )
        .unwrap();
        doc.append_batch(&MemoryWriteBatch {
            session_id: format!("seed-{offset}"),
            project_id: Some("same-project".into()),
            occurred_at: time,
            source_from_seq: 1,
            source_until_seq: 3,
            candidates: vec![candidate(body), candidate("identical note")],
        })
        .unwrap();
        doc.append_batch(&MemoryWriteBatch {
            session_id: format!("skip-{offset}"),
            project_id: Some("separate-project".into()),
            occurred_at: time + 1,
            source_from_seq: 1,
            source_until_seq: 3,
            candidates: vec![candidate(&format!("separate maintenance windows {offset}"))],
        })
        .unwrap();
        let path = root.join(format!("memory/{date}.md"));
        std::fs::write(&path, doc.render().unwrap()).unwrap();
        path
    })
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
        session_kind: talos_types::SessionKind::Standard,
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
                    agent_origin: None,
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
        session_kind: talos_types::SessionKind::Standard,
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
