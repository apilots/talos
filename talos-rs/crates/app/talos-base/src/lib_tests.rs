use super::{
    apply_runtime_options, build_application_runtime_with_migration_dir, resolve_webui_dir,
    TalosServerOptions, WebuiLookupInput, WebuiLookupResult,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
#[cfg(all(feature = "server", feature = "relay-client"))]
use std::sync::Arc;
use talos_config::{
    AgentDefinitionConfig, AgentProviderConfig, Config, ProviderModelConfig, TalosPaths,
};
use tokio::time::Duration;

#[path = "upload_process_test.rs"]
mod upload_process_test;

#[path = "application_shutdown_tests.rs"]
mod shutdown_tests;

#[path = "desktop_cloud_grant_tests.rs"]
mod cloud_grant_tests;

#[path = "agent_retry_tests.rs"]
mod agent_retry_tests;

static TEMP_DIR_COUNTER: AtomicUsize = AtomicUsize::new(0);

fn test_migrations_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite")
}

pub(crate) fn fixture_config_json(config: &Config) -> serde_json::Value {
    let mut value = serde_json::to_value(config).unwrap();
    value["logging"].as_object_mut().unwrap().remove("file");
    value["storage"]
        .as_object_mut()
        .unwrap()
        .remove("connection_string");
    value
}

pub(crate) fn persist_fixture_config(config: &Config) {
    std::fs::write(
        config.source_path(),
        serde_json::to_vec(&fixture_config_json(config)).unwrap(),
    )
    .unwrap();
}

pub(crate) async fn spawn_local_chat_llm_fixture(
    title_text: &'static str,
    stream_text: &'static str,
) -> (talos_config::LlmConfig, talos_llm_mock::MockHttpServer) {
    let upstream = talos_llm_mock::MockHttpServer::start_with_handler(move |path, request| {
        if path != "/v1/chat/completions" {
            return talos_llm_mock::MockResponse::status(
                "404 Not Found",
                "application/json",
                r#"{"error":{"message":"unexpected mock route"}}"#,
            );
        }
        let text = if request["stream"] == true {
            stream_text
        } else {
            title_text
        };
        talos_llm_mock::ScriptResponse {
            text: Some(text.into()),
            ..Default::default()
        }
        .to_mock_response(path, request)
    })
    .await;
    let llm: talos_config::LlmConfig = serde_json::from_value(serde_json::json!({
        "provider": "local-test",
        "model": "review",
        "custom_providers": {
            "local-test": {
                "name": "Local test",
                "protocol": "chat",
                "base_url": upstream.url_with_path("v1"),
                "models": [{"id": "review"}]
            }
        }
    }))
    .unwrap();
    (llm, upstream)
}

#[test]
fn desktop_uses_turn_scoped_ownership() {
    assert_eq!(
        super::desktop_session_options().session_ownership,
        Some(super::SessionOwnershipPolicy {
            kind: talos_error::SessionOwnerKind::Desktop,
        }),
    );
}

#[test]
fn resolve_webui_dir_uses_explicit_env_dir() {
    let root = temp_test_dir("webui-env");
    let webui = root.join("custom-webui");
    create_webui_bundle(&webui);

    let result = resolve_webui_dir(WebuiLookupInput {
        env_dir: Some(webui.clone()),
        current_exe: None,
        current_dir: None,
    });

    assert_eq!(result, WebuiLookupResult::Found(canonical(webui)));
    let _ = fs::remove_dir_all(root);
}

#[test]
fn resolve_webui_dir_reports_invalid_explicit_env_dir() {
    let root = temp_test_dir("webui-invalid-env");
    let webui = root.join("missing-webui");

    let result = resolve_webui_dir(WebuiLookupInput {
        env_dir: Some(webui.clone()),
        current_exe: None,
        current_dir: None,
    });

    assert_eq!(result, WebuiLookupResult::InvalidEnv(webui));
    let _ = fs::remove_dir_all(root);
}

#[test]
fn resolve_webui_dir_supports_installed_bin_sibling_layout() {
    let root = temp_test_dir("webui-installed");
    let bin = root.join("bin");
    let webui = root.join("webui");
    fs::create_dir_all(&bin).expect("bin dir should be created");
    create_webui_bundle(&webui);

    let result = resolve_webui_dir(WebuiLookupInput {
        env_dir: None,
        current_exe: Some(bin.join("talos-server")),
        current_dir: None,
    });

    assert_eq!(result, WebuiLookupResult::Found(canonical(webui)));
    let _ = fs::remove_dir_all(root);
}

#[test]
fn resolve_webui_dir_supports_current_dir_webui_layout() {
    let root = temp_test_dir("webui-current-dir");
    let webui = root.join("webui");
    create_webui_bundle(&webui);

    let result = resolve_webui_dir(WebuiLookupInput {
        env_dir: None,
        current_exe: None,
        current_dir: Some(root.clone()),
    });

    assert_eq!(result, WebuiLookupResult::Found(canonical(webui)));
    let _ = fs::remove_dir_all(root);
}

#[test]
fn resolve_webui_dir_returns_missing_without_candidates() {
    let root = temp_test_dir("webui-missing");

    let result = resolve_webui_dir(WebuiLookupInput {
        env_dir: None,
        current_exe: Some(root.join("bin").join("talos-server")),
        current_dir: Some(root.clone()),
    });

    assert_eq!(result, WebuiLookupResult::Missing);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn apply_runtime_options_updates_gateway_and_logging() {
    let config = Config::default();
    let options = TalosServerOptions {
        host: Some("127.0.0.1".to_string()),
        port: Some(18080),
        logging_stdout: Some(false),
        auth_disabled: None,
        webui_dir: None,
        session_ownership: None,
        computer_registration: Default::default(),
    };

    let updated = apply_runtime_options(config, Some(&options));

    assert_eq!(updated.gateway.host, "127.0.0.1");
    assert_eq!(updated.gateway.port, 18080);
    assert!(!updated.logging.stdout);
}

fn temp_test_dir(label: &str) -> PathBuf {
    let id = TEMP_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("talos-base-{label}-{}-{id}", std::process::id()));
    fs::create_dir_all(&path).expect("temp test dir should be created");
    path
}

fn create_webui_bundle(path: &Path) {
    fs::create_dir_all(path).expect("webui dir should be created");
    fs::write(path.join("index.html"), "<!doctype html>").expect("index.html should be written");
}

fn canonical(path: PathBuf) -> PathBuf {
    path.canonicalize().unwrap_or(path)
}

fn isolate_runtime_workspace(config: &mut Config, label: &str) -> PathBuf {
    let workspace = temp_test_dir(label);
    config.agent.kernel.workspace_dir = workspace.to_string_lossy().to_string();
    *config = config
        .clone()
        .with_runtime_paths(TalosPaths::from_home(workspace.clone()));
    workspace
}

fn provider_model(id: &str) -> ProviderModelConfig {
    ProviderModelConfig {
        name: id.to_string(),
        context_window: 32_768,
        ..ProviderModelConfig::new(id)
    }
}

#[tokio::test]
async fn application_runtime_builds_when_model_key_is_missing() {
    let mut config = Config::default();
    let workspace = isolate_runtime_workspace(&mut config, "runtime-missing-key");
    config.gateway.auth = false;
    config.storage.connection_string = ":memory:".to_string();
    config.llm.anthropic.models = vec![provider_model(&config.llm.model)];
    config.llm.anthropic.api_key = None;

    let runtime = build_application_runtime_with_migration_dir(config, &test_migrations_dir())
        .await
        .expect("runtime should start before model setup is complete");

    assert_eq!(runtime.config.llm.provider, "anthropic");
    runtime.shutdown().await.unwrap();
    let _ = fs::remove_dir_all(workspace);
}

#[tokio::test]
async fn database_migration_failure_stops_before_product_upgrades_and_runtime() {
    let mut config = Config::default();
    let workspace = isolate_runtime_workspace(&mut config, "runtime-migration-failure");
    config.gateway.auth = false;
    config.storage.connection_string = ":memory:".to_string();
    let missing_migrations = workspace.join("missing-migrations");

    let error =
        match build_application_runtime_with_migration_dir(config, &missing_migrations).await {
            Ok(_) => panic!("database migration failure must stop startup"),
            Err(error) => error,
        };

    assert!(error.to_string().contains("load store migrations"));
    assert!(!workspace.join("upgrades/state.json").exists());
    assert!(!workspace.join("workspace-talos/anonymous").exists());
    let _ = fs::remove_dir_all(workspace);
}

#[tokio::test]
async fn production_app_server_entrypoint_fails_on_invalid_runtime_prerequisite_without_healthy_notice(
) {
    let mut config = Config::default();
    let workspace = isolate_runtime_workspace(&mut config, "app-server-startup-failure");
    config.gateway.auth = false;
    config.llm.anthropic.models = vec![provider_model(&config.llm.model)];

    // Seed an incompatible legacy talos.db in the runtime's TALOS_HOME so the
    // production startup entrypoint fails closed before entering stdio or reporting ready.
    let db_path = config.talos_paths().data_dir.join("talos.db");
    fs::create_dir_all(db_path.parent().unwrap()).unwrap();
    let mut conn = <sqlx::SqliteConnection as sqlx::Connection>::connect(&format!(
        "sqlite://{}?mode=rwc",
        db_path.display()
    ))
    .await
    .unwrap();
    sqlx::query("CREATE TABLE execution_sessions (session_id TEXT PRIMARY KEY)")
        .execute(&mut conn)
        .await
        .unwrap();
    sqlx::Connection::close(conn).await.unwrap();

    let error =
        super::run_json_rpc_stdio_after_startup(config.clone(), crate::LocalProduct::Desktop)
            .await
            .unwrap_err();
    assert!(error.is_code(talos_error::ErrorCode::Conflict));

    // Also verify build_application_runtime_with_policy fails directly when storage cannot open.
    let mut bad_storage = config;
    let bad_dir = workspace.join("not-a-db-file");
    fs::create_dir_all(&bad_dir).unwrap();
    bad_storage.storage.connection_string = bad_dir.to_string_lossy().into();
    let storage_err = super::application_runtime::build_application_runtime_with_policy(
        bad_storage,
        Some(&test_migrations_dir()),
        super::desktop_session_options().session_ownership.unwrap(),
        crate::LocalProduct::Desktop,
        crate::ComputerRegistration::LocalOnly,
    )
    .await
    .err()
    .expect("directory storage path must fail startup");
    assert!(!storage_err.to_api_error().message.is_empty());

    let _ = fs::remove_dir_all(workspace);
}

#[test]
fn runtime_config_rejects_invalid_profile_usage_retention() {
    let mut config = Config::default();
    config.automation.profile_usage_retention.retention_days = 0;

    let error = match config.validate_runtime() {
        Ok(_) => panic!("invalid Profile retention should fail runtime validation"),
        Err(error) => error,
    };

    assert!(error
        .to_string()
        .contains("profile_usage_retention.retention_days"));
}

#[tokio::test]
async fn application_runtime_registers_configured_default_agent() {
    let mut config = Config::default();
    let workspace = isolate_runtime_workspace(&mut config, "runtime-agent");
    config.gateway.auth = false;
    config.storage.connection_string = ":memory:".to_string();
    config.llm.model = "global-model".to_string();
    config.llm.anthropic.models = vec![provider_model("global-model")];
    config.agent.agents = vec![AgentDefinitionConfig {
        conversation_session_id: None,
        workspace_scope: Default::default(),
        id: "reviewer".to_string(),
        name: "Reviewer".to_string(),
        enabled: true,
        description: Some("Review agent".to_string()),
        provider: Some(AgentProviderConfig::Kernel {
            kernel: Box::new(config.agent.kernel.clone()),
        }),
    }];

    let runtime = build_application_runtime_with_migration_dir(config, &test_migrations_dir())
        .await
        .expect("runtime should build with configured agent");

    runtime
        .service
        .ensure_new_session_eligible(
            &talos_service::Actor::regular("user"),
            talos_types::AgentProviderKind::Kernel,
            Some("reviewer"),
            None,
        )
        .await
        .expect("configured agent should be eligible for new sessions");
    runtime.shutdown().await.unwrap();
    let _ = fs::remove_dir_all(workspace);
}

#[tokio::test]
async fn application_runtime_checks_agent_eligibility_explicitly() {
    let mut config = Config::default();
    let workspace = isolate_runtime_workspace(&mut config, "runtime-disabled-agent");
    config.gateway.auth = false;
    config.storage.connection_string = ":memory:".to_string();
    config.llm.model = "global-model".to_string();
    config.llm.anthropic.models = vec![provider_model("global-model")];
    config.agent.agents = vec![
        AgentDefinitionConfig {
            conversation_session_id: None,
            workspace_scope: Default::default(),
            id: "disabled".to_string(),
            name: "Disabled".to_string(),
            enabled: false,
            description: None,
            provider: None,
        },
        AgentDefinitionConfig {
            conversation_session_id: None,
            workspace_scope: Default::default(),
            id: "enabled".to_string(),
            name: "Enabled".to_string(),
            enabled: true,
            description: None,
            provider: Some(AgentProviderConfig::Kernel {
                kernel: Box::new(config.agent.kernel.clone()),
            }),
        },
    ];

    let runtime = build_application_runtime_with_migration_dir(config, &test_migrations_dir())
        .await
        .expect("runtime should build with enabled agent");

    runtime
        .service
        .ensure_new_session_eligible(
            &talos_service::Actor::regular("user"),
            talos_types::AgentProviderKind::Kernel,
            None,
            None,
        )
        .await
        .unwrap();
    runtime
        .service
        .ensure_new_session_eligible(
            &talos_service::Actor::regular("user"),
            talos_types::AgentProviderKind::Kernel,
            Some("enabled"),
            None,
        )
        .await
        .unwrap();
    let err = runtime
        .service
        .ensure_new_session_eligible(
            &talos_service::Actor::regular("user"),
            talos_types::AgentProviderKind::Kernel,
            Some("disabled"),
            None,
        )
        .await
        .unwrap_err();
    assert!(err.is_code(talos_error::ErrorCode::Conflict));
    runtime.shutdown().await.unwrap();
    let _ = fs::remove_dir_all(workspace);
}

#[cfg(feature = "server")]
#[tokio::test]
async fn server_without_connections_enforces_runtime_eligibility_and_history() {
    use talos_types::{
        AgentAvatar, AgentAvatarColor, AgentAvatarShape, AgentCreateRequest, AgentDeleteRequest,
        AgentProviderKind, AgentRef, AgentUpdateRequest, RecoverTimelineRequest,
        SessionHistoryRequest, StartTurnRequest, LOCAL_COMPUTER_ID,
    };

    let mut config = Config::default();
    let workspace = isolate_runtime_workspace(&mut config, "server-eligibility");
    config.gateway.auth = false;
    config.storage.connection_string = workspace.join("server.sqlite").to_string_lossy().into();
    config.llm.model = "global-model".to_string();
    config.llm.anthropic.models = vec![provider_model("global-model")];
    config.llm.anthropic.api_key = None;
    config.connections.registration = None;
    std::fs::create_dir_all(config.source_path().parent().unwrap()).unwrap();
    persist_fixture_config(&config);

    let runtime = super::application_runtime::build_application_runtime_with_policy(
        config,
        Some(&test_migrations_dir()),
        Default::default(),
        crate::LocalProduct::Server,
        crate::ComputerRegistration::LocalOnly,
    )
    .await
    .unwrap();
    assert!(runtime.connections_session.lock().await.is_none());

    let alice = talos_service::Actor::auth_disabled();
    let bob = talos_service::Actor::regular("bob");
    let avatar = AgentAvatar::Preset {
        shape: AgentAvatarShape::Orbit,
        color: AgentAvatarColor::Blue,
    };
    let reviewer_ref = AgentRef {
        node_id: LOCAL_COMPUTER_ID.into(),
        agent_id: "reviewer".into(),
    };
    let reviewer = runtime
        .service
        .create_agent(
            &alice,
            AgentCreateRequest {
                agent_ref: reviewer_ref.clone(),
                name: "Reviewer".into(),
                enabled: true,
                description: "Review code".into(),
                provider_kind: AgentProviderKind::Kernel,
                avatar: avatar.clone(),
                model_selection: None,
                team_id: None,
            },
        )
        .await
        .unwrap();
    let _other_agent = runtime
        .service
        .create_agent(
            &alice,
            AgentCreateRequest {
                agent_ref: AgentRef {
                    node_id: LOCAL_COMPUTER_ID.into(),
                    agent_id: "other-agent".into(),
                },
                name: "Other".into(),
                enabled: true,
                description: String::new(),
                provider_kind: AgentProviderKind::Kernel,
                avatar: avatar.clone(),
                model_selection: None,
                team_id: None,
            },
        )
        .await
        .unwrap();

    let session_id = reviewer
        .summary
        .conversation_session_id
        .clone()
        .expect("created agent should have fixed conversation");
    let start_req = |provider_kind: Option<AgentProviderKind>, node_id: Option<&str>, sid: &str| {
        StartTurnRequest {
            provider_kind,
            git_placement: None,
            node_id: node_id.map(str::to_owned),
            session_id: sid.to_owned(),
            input: talos_agent_api::AgentUserInput {
                content: vec![talos_types::AgentUserContent::Text {
                    text: "hello".into(),
                }],
            },
            model_selection: None,
            user_permission_mode: None,
            project_id: None,
            current_directory: None,
            client_request_id: None,
        }
    };

    // Foreign-target request fails before creating a Session.
    let foreign_err = runtime
        .service
        .start_turn(
            &alice,
            talos_types::talos::SessionSource::http(),
            start_req(None, Some("foreign-computer"), &session_id),
            None,
        )
        .await
        .unwrap_err();
    assert!(foreign_err.is_code(talos_error::ErrorCode::ResourceNotFound));
    assert!(runtime
        .session_store
        .get_session_record(&session_id)
        .await
        .unwrap()
        .is_none());

    // Start one durable turn on the enabled Agent and wait for it to settle.
    let first_turn = runtime
        .service
        .start_turn(
            &alice,
            talos_types::talos::SessionSource::http(),
            start_req(None, Some(LOCAL_COMPUTER_ID), &session_id),
            None,
        )
        .await
        .unwrap();
    let session_record = runtime
        .session_store
        .get_session_record(&session_id)
        .await
        .unwrap()
        .unwrap();
    let workspace_user_id = runtime
        .session_store
        .get_workspace_user_id(&session_record.id)
        .await
        .unwrap()
        .unwrap_or_else(|| session_record.user_id.clone());
    let session_context = agent_protocol::AgentSessionContext::from_saved_ids(
        session_record.session_kind,
        session_record.provider_kind,
        session_record.bound_agent_id.clone(),
        session_record.id.clone(),
        session_record.workspace_id.clone(),
        workspace_user_id,
    );
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let active_cleared = runtime
                .service
                .get_active_turn(&alice, &session_id)
                .await
                .unwrap()
                .active_turn
                .is_none();
            let store = runtime
                .execution
                .as_ref()
                .expect("execution runtime")
                .execution_store();
            let state = match store.saved_session(&session_context).await.unwrap() {
                Some(saved) => store.execution_state(&saved).await.unwrap(),
                None => None,
            };
            let settled = state.is_some_and(|state| {
                state.active_turn.is_none()
                    && state.history_cursor.completed_turn_id.as_deref()
                        == Some(first_turn.turn_id.as_str())
            });
            if active_cleared && settled {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    // Wrong-user requests fail for both session reads and turn submission.
    assert!(runtime
        .service
        .get_session(&bob, &session_id)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ResourceNotFound));
    assert!(runtime
        .service
        .start_turn(
            &bob,
            talos_types::talos::SessionSource::http(),
            start_req(None, Some(LOCAL_COMPUTER_ID), &session_id),
            None,
        )
        .await
        .is_err());

    // Disable `reviewer` at runtime: new conversations cannot start for it,
    // and the existing Session binding never silently switches to another Agent.
    let disabled = runtime
        .service
        .update_agent(
            &alice,
            AgentUpdateRequest {
                agent_ref: reviewer_ref.clone(),
                expected_definition_revision: reviewer.definition.definition_revision,
                expected_metadata_revision: reviewer
                    .summary
                    .metadata
                    .as_ref()
                    .map(|m| m.metadata_revision),
                name: "Reviewer".into(),
                enabled: false,
                description: "Review code".into(),
                avatar,
                model_selection: None,
            },
        )
        .await
        .unwrap();
    assert!(runtime
        .service
        .ensure_new_session_eligible(
            &alice,
            AgentProviderKind::Kernel,
            Some("reviewer"),
            Some(LOCAL_COMPUTER_ID),
        )
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::Conflict));
    assert!(runtime
        .service
        .start_turn(
            &alice,
            talos_types::talos::SessionSource::http(),
            start_req(None, Some(LOCAL_COMPUTER_ID), &session_id),
            None,
        )
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::Conflict));
    assert!(runtime
        .session_store
        .get_session_record("new-disabled-reviewer-session")
        .await
        .unwrap()
        .is_none());

    // Attempting to switch the existing Session to `other-agent` fails.
    assert!(runtime
        .service
        .start_turn(
            &alice,
            talos_types::talos::SessionSource::http(),
            start_req(
                Some(AgentProviderKind::Codex),
                Some(LOCAL_COMPUTER_ID),
                &session_id,
            ),
            None,
        )
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::InvalidRequest));
    // Omitting providerKind on the existing Session preserves its `reviewer` binding
    // (failing because `reviewer` is disabled) instead of silently switching.
    let err = runtime
        .service
        .start_turn(
            &alice,
            talos_types::talos::SessionSource::http(),
            start_req(None, Some(LOCAL_COMPUTER_ID), &session_id),
            None,
        )
        .await
        .unwrap_err();
    assert!(
        err.is_code(talos_error::ErrorCode::Conflict),
        "unexpected error for disabled bound agent: {err:?}"
    );
    assert_eq!(
        runtime
            .session_store
            .get_session_record(&session_id)
            .await
            .unwrap()
            .unwrap()
            .bound_agent_id
            .as_deref(),
        Some("reviewer")
    );

    // Retire `reviewer` and verify the historical Session remains readable by its owner.
    runtime
        .service
        .delete_agent(
            &alice,
            AgentDeleteRequest {
                agent_ref: reviewer_ref,
                expected_definition_revision: disabled.definition.definition_revision,
            },
        )
        .await
        .unwrap();
    assert!(runtime
        .service
        .ensure_new_session_eligible(&alice, AgentProviderKind::Kernel, Some("reviewer"), None)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ResourceNotFound));

    let loaded = runtime
        .service
        .get_session(&alice, &session_id)
        .await
        .unwrap();
    assert_eq!(loaded.id, session_id);
    let history = runtime
        .service
        .get_session_history(
            &alice,
            SessionHistoryRequest {
                passive: false,
                session_id: session_id.clone(),
                cursor: None,
                limit: Some(50),
                sort: None,
            },
        )
        .await
        .unwrap();
    assert!(!history.data.is_empty());
    let recovered = runtime
        .service
        .recover_timeline(
            &alice,
            RecoverTimelineRequest {
                session_id: session_id.clone(),
                after_event_id: None,
                replay_limit: Some(50),
            },
        )
        .await
        .unwrap();
    assert!(!recovered.replay.events.is_empty());
    assert!(runtime
        .service
        .get_session_history(
            &bob,
            SessionHistoryRequest {
                passive: false,
                session_id,
                cursor: None,
                limit: Some(50),
                sort: None,
            },
        )
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ResourceNotFound));

    runtime.shutdown().await.unwrap();
    let _ = fs::remove_dir_all(workspace);
}

#[cfg(unix)]
#[path = "application_mcp_tests.rs"]
mod mcp_tests;

#[path = "mcp_credentials_tests.rs"]
mod mcp_credentials_tests;

#[path = "mcp_oauth_tests.rs"]
mod mcp_oauth_tests;

#[cfg(all(feature = "server", feature = "relay-client"))]
#[path = "relay_tests.rs"]
mod relay_tests;

#[cfg(all(feature = "server", feature = "relay-client"))]
#[path = "relay_routing_tests.rs"]
mod relay_routing_tests;

#[tokio::test]
async fn product_management_assembly_does_not_open_the_live_execution_namespace() {
    use talos_fs::FileSystem;
    let mut config = Config::default();
    let workspace = isolate_runtime_workspace(&mut config, "product-only-management");
    config.gateway.auth = false;
    config.storage.connection_string = workspace.join("management.sqlite").to_string_lossy().into();
    let execution_dir = config.talos_paths().data_dir.join("worker");
    let lock = execution_dir.join("execution.lock");
    let executor_lock = talos_fs::std_fs().try_file_lock(&lock).unwrap().unwrap();
    let runtime = super::application_runtime::build_product_runtime(
        config.clone(),
        Some(&test_migrations_dir()),
        false,
    )
    .await
    .unwrap();
    assert!(!runtime.service.nodes.is_local());
    assert!(!execution_dir.join("execution.sqlite").exists());
    assert!(!execution_dir.join("execution-admission").exists());
    // Session definition queries use product persistence even while another executor is live.
    runtime
        .service
        .session_automation(&talos_service::Actor::auth_disabled(), "missing")
        .await
        .unwrap_err();
    use talos_store::file::FileStore;
    let storage = super::application_storage::connect_application_storage(&config)
        .await
        .unwrap();
    let files = talos_store::file::SqliteFileStore::new(&storage);
    files
        .create_file(talos_store::file::FileRecord {
            file_id: "live-upload".into(),
            owner_user_id: "owner".into(),
            project_id: None,
            storage_id: "local".into(),
            object_key: "files/live-upload/body".into(),
            original_filename: "body.txt".into(),
            mime_type: None,
            size_bytes: None,
            status: talos_store::file::FileStatus::Uploading,
            tags: vec![],
            metadata: Default::default(),
            created_at: 1,
            updated_at: 1,
        })
        .await
        .unwrap();
    let second = super::application_runtime::build_product_runtime(
        config,
        Some(&test_migrations_dir()),
        false,
    )
    .await
    .unwrap();
    let upload = files
        .get_file_for_owner(&talos_store::file::FileOwnerKey {
            file_id: "live-upload".into(),
            owner_user_id: "owner".into(),
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(upload.status, talos_store::file::FileStatus::Uploading);
    drop(second);
    drop(files);
    drop(storage);
    drop(runtime);
    drop(executor_lock);
    fs::remove_dir_all(workspace).unwrap();
}

#[tokio::test]
async fn personal_product_assembly_has_no_registration_authority() {
    let mut config = Config::default();
    let workspace = isolate_runtime_workspace(&mut config, "personal-no-connections");
    config.gateway.auth = false;
    config.storage.connection_string = workspace.join("personal.sqlite").to_string_lossy().into();
    config.llm.anthropic.models = vec![provider_model(&config.llm.model)];
    std::fs::create_dir_all(config.source_path().parent().unwrap()).unwrap();
    config.save(config.source_path().to_str().unwrap()).unwrap();
    let runtime = super::application_runtime::build_application_runtime_with_policy(
        config,
        Some(&test_migrations_dir()),
        Default::default(),
        crate::LocalProduct::AppServer,
        Default::default(),
    )
    .await
    .unwrap();
    assert!(!runtime.service.nodes.is_local());
    assert!(runtime.execution.is_some());
    let denied = runtime
        .service
        .nodes
        .create_node(
            &talos_service::Actor::regular("owner"),
            talos_types::CreateNodeRequest {
                display_name: "not-a-local-registration".into(),
                owner_user_id: None,
                credential_expires_at: chrono::Utc::now().timestamp() + 60,
            },
        )
        .await
        .err()
        .expect("personal assembly cannot provision nodes");
    assert!(denied.is_code(talos_error::ErrorCode::Unauthenticated));
    let embedded = runtime
        .service
        .list_computers(&talos_service::Actor::auth_disabled(), Default::default())
        .await
        .unwrap();
    assert_eq!(embedded.data.len(), 1);
    assert_eq!(embedded.data[0].node_id, talos_types::LOCAL_COMPUTER_ID);
    runtime.shutdown().await.unwrap();
}

#[cfg(feature = "server")]
#[tokio::test]
async fn server_product_assembly_shares_connections_admission_with_product_operations() {
    let mut config = Config::default();
    let workspace = isolate_runtime_workspace(&mut config, "server-connections-gates");
    config.gateway.auth = false;
    config.storage.connection_string = workspace.join("server.sqlite").to_string_lossy().into();
    config.llm.anthropic.models = vec![provider_model(&config.llm.model)];
    let runtime = super::application_runtime::build_application_runtime_with_policy(
        config,
        Some(&test_migrations_dir()),
        Default::default(),
        crate::LocalProduct::Server,
        Default::default(),
    )
    .await
    .unwrap();
    assert!(runtime.service.nodes.is_local());
    let read = runtime
        .service
        .nodes
        .admission_gates()
        .for_key(talos_types::LOCAL_COMPUTER_ID)
        .read_owned()
        .await;
    let write = runtime
        .service
        .nodes
        .admission_gates()
        .for_key(talos_types::LOCAL_COMPUTER_ID);
    assert!(write.try_write().is_err());
    drop(read);
    assert!(write.try_write().is_ok());
    runtime.shutdown().await.unwrap();
}

#[cfg(not(feature = "server"))]
#[tokio::test]
async fn personal_build_rejects_server_composition_before_opening_storage() {
    let mut config = Config::default();
    let workspace = isolate_runtime_workspace(&mut config, "unsupported-server");
    let database = workspace.join("server.sqlite");
    config.storage.connection_string = database.to_string_lossy().into();
    let error = super::application_runtime::build_application_runtime_with_policy(
        config,
        Some(&workspace.join("missing-migrations")),
        Default::default(),
        crate::LocalProduct::Server,
        Default::default(),
    )
    .await
    .err()
    .expect("personal build must not emulate Server authority");
    assert!(error.is_code(talos_error::ErrorCode::ServiceUnavailable));
    assert!(!database.exists());
}
