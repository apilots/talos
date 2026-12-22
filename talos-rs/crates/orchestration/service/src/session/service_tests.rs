use crate::test_support::test_session_record;
use std::sync::{Arc, Mutex};

use agent_protocol::{AgentContext, AgentSessionContext};
use async_trait::async_trait;
use talos_agent_api::AgentTurnRef;
use talos_error::TalosResult;
use talos_store::project::{ProjectRecord, ProjectStore, StorageProjectStore};
use talos_store::session::{DatabaseSessionStore, SessionQuery, SessionRecord, SessionStore};
use talos_types::talos::{SessionSource, SessionSourceProvider, SessionSourceType};
use talos_types::{
    ContextUsage, ModelRef, ModelSelection, SessionConf, SessionPatch, UserPermissionMode,
};

use super::CreateSessionParams;

#[path = "session_compatibility_tests.rs"]
mod compatibility_tests;

async fn sqlite_stores() -> (Arc<DatabaseSessionStore>, Arc<StorageProjectStore>) {
    let storage = talos_store::in_memory_storage().await.unwrap();
    (
        Arc::new(DatabaseSessionStore::new(storage.clone()).await.unwrap()),
        Arc::new(StorageProjectStore::new(storage).await.unwrap()),
    )
}

async fn isolated_session_service(config: talos_types::TalosConfig) -> super::SessionService {
    let (sessions, projects) = sqlite_stores().await;
    crate::test_support::session_service(sessions, projects, config).await
}

async fn seed_project(
    service: &super::SessionService,
    projects: &StorageProjectStore,
    user_id: &str,
) -> ProjectRecord {
    let project = projects
        .create_project_on_node(
            "Project",
            std::path::Path::new("/tmp/project"),
            user_id,
            "embedded",
        )
        .await
        .unwrap();
    service
        .worker_environment("embedded", user_id)
        .await
        .unwrap()
        .import_project(
            super::SessionService::environment_context(user_id, None),
            agent_protocol::ProjectDetails {
                project_id: project.project_id.clone(),
                name: project.name.clone(),
                directory: project.directory.to_str().unwrap().into(),
                created_at: project.created_at,
                updated_at: project.updated_at,
            },
        )
        .await
        .unwrap();
    project
}

fn provider_model(id: &str) -> talos_config::ProviderModelConfig {
    talos_config::ProviderModelConfig {
        name: id.to_string(),
        context_window: 32_768,
        ..talos_config::ProviderModelConfig::new(id)
    }
}

pub(super) fn config_with_model(provider: &str, model: &str) -> talos_types::TalosConfig {
    let mut config = talos_types::TalosConfig::default();
    config.llm.provider = provider.to_string();
    config.llm.model = model.to_string();
    let models = match provider {
        "anthropic" => &mut config.llm.anthropic.models,
        "openai" => &mut config.llm.openai.models,
        other => panic!("unsupported test provider {other}"),
    };
    models.push(provider_model(model));
    config
}

fn source() -> SessionSource {
    SessionSource {
        source_type: SessionSourceType::System,
        source_provider: SessionSourceProvider::Http,
        channel_id: None,
        thread_id: None,
        environment: None,
    }
}

pub(super) fn create_session_params(
    source: SessionSource,
    target_agent: &str,
    model_selection: Option<ModelSelection>,
) -> CreateSessionParams {
    CreateSessionParams {
        session_id: None,
        source,
        user_id: "user-1".to_string(),
        target_agent: target_agent.to_string(),
        execution_node_id: "embedded".to_string(),
        model_selection,
        conf: None,
        workspace_id: "default".to_string(),
        project_id: None,
        current_directory: None,
    }
}

#[tokio::test]
async fn agent_context_is_built_once_from_session_authorities() {
    let config = config_with_model("anthropic", "global-model");
    let mut expected_workspace = config.resolve_workspace("default", "user-1").unwrap();
    expected_workspace.root.clear();
    let (sessions, projects) = sqlite_stores().await;
    let service = crate::test_support::session_service(sessions, projects.clone(), config).await;
    let project = seed_project(&service, &projects, "user-1").await;
    let mut session = service
        .create_session(create_session_params(source(), "agent-1", None))
        .await
        .unwrap();
    session.project_id = Some(project.project_id.clone());
    session.environment = Some(talos_types::talos::TalosSessionEnvironment {
        directory: std::path::PathBuf::from("/remote/workspace"),
        connection_mode: talos_types::talos::TalosConnectionMode::Remote,
    });
    let identity = AgentTurnRef::new(session.id.clone(), "turn-1");
    let model_selection = session.conf.model_selection.clone().unwrap();
    let expected = AgentContext {
        tree_identity: talos_types::SessionTreeIdentity::Primary,
        history_cursor: Some(talos_types::SessionHistoryCursor {
            history_generation: 0,
            completed_turn_id: None,
            completed_event_sequence: 0,
        }),
        session: AgentSessionContext {
            definition: None,
            agent_id: "agent-1".to_string(),
            session_id: identity.session_id.clone(),
            workspace: expected_workspace.clone(),
        },
        turn_id: identity.turn_id.clone(),
        project_id: Some(project.project_id),
        working_directory: Some(std::path::PathBuf::from("/tmp/project")),
        environment: session.environment.clone(),
        model: None,
        model_selection,
        permission_mode: None,
    };

    assert_eq!(
        service
            .build_agent_context(&session, identity)
            .await
            .unwrap(),
        expected
    );
    assert_eq!(
        service.build_agent_session_context(&session).await.unwrap(),
        AgentSessionContext {
            definition: None,
            agent_id: session.agent_id.clone(),
            session_id: session.id.clone(),
            workspace: expected_workspace,
        }
    );
}

#[tokio::test]
async fn create_session_without_selection_uses_global_default() {
    let base_config = config_with_model("anthropic", "global-model");
    let service = isolated_session_service(base_config).await;
    let session = service
        .create_session(create_session_params(source(), "default", None))
        .await
        .expect("session should be created");

    assert_eq!(
        session.conf.model_selection,
        Some(ModelSelection::without_reasoning(ModelRef {
            provider: "anthropic".to_string(),
            id: "global-model".to_string(),
        }))
    );
}

#[tokio::test]
async fn create_session_persists_configured_default_reasoning_effort() {
    let mut config = config_with_model("anthropic", "reasoning-model");
    config.llm.anthropic.models[0].reasoning = true;
    config.llm.anthropic.models[0].reasoning_effort = talos_config::ReasoningEffort::High;
    let service = isolated_session_service(config).await;

    let session = service
        .create_session(create_session_params(source(), "default", None))
        .await
        .unwrap();

    assert_eq!(
        session.conf.model_selection.unwrap().reasoning_effort,
        Some(talos_config::ReasoningEffort::High)
    );
}

#[tokio::test]
async fn session_without_override_does_not_assume_server_permissions() {
    let mut config = config_with_model("anthropic", "default-model");
    config
        .agent
        .kernel
        .tools
        .sandbox_policy
        .user_permission_mode = talos_config::ToolUserPermissionModeConfig::ApproveForMe;
    let service = isolated_session_service(config).await;

    let session = service
        .create_session(create_session_params(source(), "default", None))
        .await
        .expect("session should be created");
    let info = service.session_info(&session).await.unwrap();

    assert_eq!(
        (info.configured_default_mode, info.effective_mode,),
        (None, None)
    );
}

#[tokio::test]
async fn create_session_permission_override_wins_over_configured_default() {
    let mut config = config_with_model("anthropic", "default-model");
    config
        .agent
        .kernel
        .tools
        .sandbox_policy
        .user_permission_mode = talos_config::ToolUserPermissionModeConfig::ApproveForMe;
    let service = isolated_session_service(config).await;
    let mut params = create_session_params(source(), "default", None);
    params.conf = Some(SessionConf {
        model_selection: None,
        user_permission_mode: Some(UserPermissionMode::AskForApproval),
    });

    let session = service
        .create_session(params)
        .await
        .expect("session should be created");
    let info = service.session_info(&session).await.unwrap();

    assert_eq!(
        (
            session.conf.user_permission_mode,
            info.configured_default_mode,
            info.effective_mode,
        ),
        (
            Some(UserPermissionMode::AskForApproval),
            None,
            Some(UserPermissionMode::AskForApproval),
        )
    );
}

#[tokio::test]
async fn runtime_config_reload_changes_new_session_default_model() {
    let base_config = config_with_model("anthropic", "old-model");
    let worker_config = Arc::new(std::sync::RwLock::new(base_config.clone()));
    let coordinator = crate::test_support::with_worker_environment(
        Arc::new(crate::test_support::NoopAgentCoordinator),
        Arc::new(
            crate::manager::Manager::new(worker_config.clone(), Some(std::env::temp_dir()))
                .with_execution_history(Arc::new(
                    talos_store::WorkerExecutionStore::open(
                        &tempfile::tempdir().unwrap().path().join("worker.sqlite"),
                    )
                    .await
                    .unwrap(),
                )),
        ),
    );
    let service = super::SessionService::new(
        Arc::new(DatabaseSessionStore::in_memory().await.unwrap()),
        Arc::new(StorageProjectStore::in_memory().await.unwrap()),
        coordinator,
    );
    let llm = talos_config::LlmConfig {
        provider: "openai".to_string(),
        model: "new-model".to_string(),
        openai: talos_config::ProviderConfig {
            models: vec![provider_model("new-model")],
            ..Default::default()
        },
        ..Default::default()
    };

    let mut reloaded_config = config_with_model("openai", "new-model");
    reloaded_config.llm = llm;
    *worker_config.write().unwrap() = reloaded_config.clone();
    let session = service
        .create_session(create_session_params(source(), "default", None))
        .await
        .expect("session should be created");

    assert_eq!(
        session.conf.model_selection.unwrap().model_ref,
        ModelRef {
            provider: "openai".to_string(),
            id: "new-model".to_string(),
        }
    );
}

#[tokio::test]
async fn requested_session_model_wins_when_provider_is_unchanged() {
    let mut base_config = talos_types::TalosConfig::default();
    base_config.llm.provider = "anthropic".to_string();
    base_config.llm.model = "old-default".to_string();
    base_config.llm.anthropic.models = vec![provider_model("old-default")];
    let worker_config = Arc::new(std::sync::RwLock::new(base_config.clone()));
    let coordinator = crate::test_support::with_worker_environment(
        Arc::new(crate::test_support::NoopAgentCoordinator),
        Arc::new(
            crate::manager::Manager::new(worker_config.clone(), Some(std::env::temp_dir()))
                .with_execution_history(Arc::new(
                    talos_store::WorkerExecutionStore::open(
                        &tempfile::tempdir().unwrap().path().join("worker.sqlite"),
                    )
                    .await
                    .unwrap(),
                )),
        ),
    );
    let service = super::SessionService::new(
        Arc::new(DatabaseSessionStore::in_memory().await.unwrap()),
        Arc::new(StorageProjectStore::in_memory().await.unwrap()),
        coordinator,
    );
    let mut llm = talos_config::LlmConfig {
        provider: "anthropic".to_string(),
        model: "new-default".to_string(),
        ..Default::default()
    };
    llm.anthropic.models = vec![
        provider_model("new-default"),
        provider_model("session-model"),
    ];

    let mut reloaded_config = talos_types::TalosConfig::default();
    reloaded_config.llm = llm;
    *worker_config.write().unwrap() = reloaded_config.clone();
    let session = service
        .create_session(create_session_params(
            source(),
            "default",
            Some(ModelSelection::without_reasoning(ModelRef {
                provider: "anthropic".to_string(),
                id: "session-model".to_string(),
            })),
        ))
        .await
        .expect("session should be created");

    assert_eq!(
        session.conf.model_selection.unwrap().model_ref,
        ModelRef {
            provider: "anthropic".to_string(),
            id: "session-model".to_string(),
        }
    );
}

#[tokio::test]
async fn create_session_persists_one_model_selection_in_conf() {
    let mut base_config = config_with_model("anthropic", "default-model");
    base_config.llm.openai.models = vec![provider_model("conf-model")];
    let service = isolated_session_service(base_config).await;
    let mut params = create_session_params(source(), "default", None);
    params.conf = Some(SessionConf {
        model_selection: Some(ModelSelection::without_reasoning(ModelRef {
            provider: "openai".to_string(),
            id: "conf-model".to_string(),
        })),
        ..SessionConf::default()
    });

    let session = service
        .create_session(params)
        .await
        .expect("session should be created");

    assert_eq!(
        session.conf.model_selection.as_ref().unwrap().model_ref,
        ModelRef {
            provider: "openai".to_string(),
            id: "conf-model".to_string(),
        }
    );
    let saved = service
        .session_store
        .get_session_record(&session.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.id, session.id);
    assert_eq!(saved.agent_id, session.agent_id);
    assert_eq!(
        service
            .load_record(&session.id)
            .await
            .unwrap()
            .unwrap()
            .conf,
        session.conf
    );
}

#[tokio::test]
async fn existing_session_keeps_persisted_selection_when_default_changes() {
    let config = Arc::new(std::sync::RwLock::new(config_with_model(
        "anthropic",
        "old-default",
    )));
    let home = tempfile::tempdir().unwrap();
    let worker = crate::manager::Manager::new(config.clone(), Some(home.path().to_owned()))
        .with_execution_history(Arc::new(
            talos_store::WorkerExecutionStore::open(&home.path().join("worker.sqlite"))
                .await
                .unwrap(),
        ));
    let initial = config.read().unwrap().clone();
    let mut service = isolated_session_service(initial).await;
    service.coordinator = crate::test_support::with_worker_environment(
        Arc::new(crate::test_support::NoopAgentCoordinator),
        Arc::new(worker),
    );
    let original = service
        .create_session(create_session_params(source(), "default", None))
        .await
        .expect("session should be created");
    assert_eq!(
        original.conf.model_selection.as_ref().unwrap().model_ref.id,
        "old-default"
    );

    let mut llm = talos_config::LlmConfig {
        provider: "anthropic".to_string(),
        model: "new-default".to_string(),
        ..Default::default()
    };
    llm.anthropic.models = vec![provider_model("old-default"), provider_model("new-default")];
    let mut reloaded_config = config_with_model("anthropic", "new-default");
    reloaded_config.llm = llm;
    *config.write().unwrap() = reloaded_config;
    let reloaded = service
        .load_record(&original.id)
        .await
        .expect("session read should succeed")
        .expect("session should exist");

    assert_eq!(
        reloaded.conf.model_selection.as_ref().unwrap().model_ref.id,
        "old-default"
    );
}

#[tokio::test]
async fn session_without_explicit_model_selection_is_rejected_without_writing() {
    let service = isolated_session_service(config_with_model("anthropic", "current-model")).await;
    let record = test_session_record("missing-selection");
    service
        .session_store
        .insert_session_record(&record)
        .await
        .unwrap();

    let before = service
        .session_store
        .get_session_record(&record.id)
        .await
        .unwrap()
        .unwrap();
    let error = service
        .list_sessions(SessionQuery::default(), false)
        .await
        .expect_err("persisted session without model selection must fail");

    assert!(error
        .to_string()
        .contains("incompatible persisted session format"));
    assert_eq!(
        service
            .session_store
            .get_session_record(&record.id)
            .await
            .unwrap()
            .unwrap(),
        before,
        "failed reads must not mutate persisted session state"
    );
}

#[tokio::test]
async fn create_session_preserves_required_default_workspace_binding() {
    let service =
        isolated_session_service(config_with_model("anthropic", "claude-3-5-sonnet")).await;

    let session = service
        .create_session(CreateSessionParams {
            workspace_id: "default".to_string(),
            ..create_session_params(source(), "default", None)
        })
        .await
        .expect("session should be created");

    assert_eq!(session.workspace_id, "default".to_string());
}

#[tokio::test]
async fn create_session_uses_a_non_default_configured_workspace_definition() {
    let mut config = config_with_model("anthropic", "claude-3-5-sonnet");
    config.workspaces = talos_config::WorkspaceConfig {
        default_workspace_id: "team".to_string(),
        definitions: vec![talos_config::WorkspaceDefinition::new(
            "team",
            "workspace-team",
        )],
    };
    let service = isolated_session_service(config).await;

    let session = service
        .create_session(CreateSessionParams {
            workspace_id: service
                .worker_environment("embedded", "user-1")
                .await
                .unwrap()
                .workspace_info(super::SessionService::environment_context("user-1", None))
                .await
                .unwrap()
                .workspace_id,
            ..create_session_params(source(), "default", None)
        })
        .await
        .unwrap();

    assert_eq!(session.workspace_id, "team");
}

#[tokio::test]
async fn create_session_rejects_an_empty_workspace_binding() {
    let service =
        isolated_session_service(config_with_model("anthropic", "claude-3-5-sonnet")).await;

    let error = service
        .create_session(CreateSessionParams {
            workspace_id: String::new(),
            ..create_session_params(source(), "default", None)
        })
        .await
        .expect_err("empty workspace binding must be rejected");

    assert!(error.to_string().contains("unsupported workspace_id"));
}

#[tokio::test]
async fn create_session_persists_an_optional_owned_project_binding() {
    let (store, projects) = sqlite_stores().await;
    let service = crate::test_support::session_service(
        store.clone(),
        projects.clone(),
        config_with_model("anthropic", "claude-3-5-sonnet"),
    )
    .await;
    let project = seed_project(&service, &projects, "user-1").await;
    let mut params = create_session_params(source(), "default", None);
    params.project_id = Some(project.project_id.clone());

    let session = service.create_session(params).await.unwrap();

    assert_eq!(
        session.project_id.as_deref(),
        Some(project.project_id.as_str())
    );
    assert_eq!(
        store
            .get_session_record(&session.id)
            .await
            .unwrap()
            .unwrap()
            .project_id
            .as_deref(),
        Some(project.project_id.as_str())
    );
}

#[tokio::test]
async fn create_session_rejects_missing_or_cross_user_project_bindings() {
    let (store, projects) = sqlite_stores().await;
    let service = crate::test_support::session_service(
        store.clone(),
        projects.clone(),
        config_with_model("anthropic", "claude-3-5-sonnet"),
    )
    .await;

    let project = seed_project(&service, &projects, "user-2").await;
    for project_id in ["missing", project.project_id.as_str()] {
        let mut params = create_session_params(source(), "default", None);
        params.project_id = Some(project_id.to_string());
        let error = service.create_session(params).await.unwrap_err();
        assert!(error.is_code(talos_error::ErrorCode::ResourceNotFound));
    }
    assert!(store
        .list_session_records(&SessionQuery::default())
        .await
        .unwrap()
        .is_empty());
}

async fn session_with_usage(
    config: talos_types::TalosConfig,
) -> (
    super::SessionService,
    SessionRecord,
    Arc<talos_storage::SqliteStorage>,
) {
    let mut record = test_session_record("with-usage");
    record.conf.model_selection = Some(ModelSelection::without_reasoning(ModelRef {
        provider: config.llm.provider.clone(),
        id: config.llm.model.clone(),
    }));
    record.title = "Previous conversation".to_string();
    record.message_count = 2;
    record.latest_turn_seq = 1;
    record.usage.tokens.total_tokens = 40;
    record.usage.context = ContextUsage::new(20, 100, 80, 1);
    let storage = talos_store::in_memory_storage().await.unwrap();
    let sessions = Arc::new(DatabaseSessionStore::new(storage.clone()).await.unwrap());
    let projects = Arc::new(StorageProjectStore::new(storage.clone()).await.unwrap());
    let service = crate::test_support::session_service(sessions, projects, config).await;
    service
        .session_store
        .insert_session_record(&record)
        .await
        .unwrap();
    let session = service.load_record(&record.id).await.unwrap().unwrap();
    assert_eq!(session.usage, record.usage);
    (service, session, storage)
}

#[tokio::test]
async fn model_selection_change_preserves_usage() {
    let mut config = config_with_model("anthropic", "model-a");
    config.llm.anthropic.models.push(provider_model("model-b"));
    use crate::test_support::recording_provider::{
        RecordingAgentCoordinator, RecordingAgentExecution, RecordingProvider,
    };
    let (mut service, session, storage) = session_with_usage(config.clone()).await;
    let (coordinator, journal) = crate::test_worker::durable_with_provider_and_fault_and_queue(
        storage.pool().clone(),
        Arc::new(RecordingAgentCoordinator),
        RecordingProvider::new(Arc::new(RecordingAgentExecution::default())),
        Default::default(),
        crate::SessionMessageQueueService::new(10).unwrap(),
        config.clone(),
        Default::default(),
    )
    .await;
    let environment = crate::manager::Manager::new(
        Arc::new(std::sync::RwLock::new(config.clone())),
        Some(std::env::temp_dir()),
    )
    .with_execution_history(journal.clone())
    .with_worktrees(Arc::new(crate::workspace::WorkerWorktreeService::new(
        journal,
        config.talos_paths().talos_home.clone(),
    )));
    service.coordinator =
        crate::test_support::with_worker_environment(coordinator, Arc::new(environment));
    service
        .patch_session(
            session.clone(),
            SessionPatch {
                conf: Some(SessionConf {
                    model_selection: Some(ModelSelection::without_reasoning(ModelRef {
                        provider: "anthropic".to_string(),
                        id: "model-b".to_string(),
                    })),
                    ..SessionConf::default()
                }),
                ..SessionPatch::default()
            },
        )
        .await
        .unwrap();

    let record = service
        .session_store
        .get_session_record(&session.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(record.id, session.id);
    assert_eq!(record.created_at, session.created_at);
    assert_eq!(
        service
            .load_record(&session.id)
            .await
            .unwrap()
            .unwrap()
            .usage,
        session.usage
    );
}

#[tokio::test]
async fn ordinary_delete_rejects_a_subagent_session() {
    let service = isolated_session_service(config_with_model("anthropic", "current-model")).await;
    let child = service
        .create_subagent_session(
            create_session_params(source(), "default", None),
            talos_types::AgentTurnRef {
                session_id: "root-session".to_string(),
                turn_id: "root-turn".to_string(),
            },
            "root-session".to_string(),
            "/root/reviewer".parse().unwrap(),
        )
        .await
        .unwrap();
    let child_id = child.id.clone();

    assert!(service
        .delete_session(child.clone())
        .await
        .is_err_and(|error| error.is_code(talos_error::ErrorCode::InvalidRequest)));
    assert!(service.delete_subagent_session(child).await.unwrap());
    assert!(service
        .session_store
        .get_session_record(&child_id)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn existing_control_plane_workspace_is_not_an_implicit_working_directory() {
    let directory = tempfile::tempdir().unwrap();
    let config = config_with_model("anthropic", "global-model").with_workspace_definition(
        talos_config::WorkspaceDefinition::new("default", directory.path()),
    );
    let workspace = config.resolve_workspace("default", "user-1").unwrap();
    std::fs::create_dir_all(&workspace.root).unwrap();
    let service = isolated_session_service(config).await;
    let session = service
        .create_session(create_session_params(source(), "agent-1", None))
        .await
        .unwrap();
    let context = service
        .build_agent_context(&session, AgentTurnRef::new(&session.id, "turn-1"))
        .await
        .unwrap();
    assert_eq!(
        context.session.workspace.workspace_id,
        workspace.workspace_id
    );
    assert_eq!(context.session.workspace.user_id, workspace.user_id);
    assert!(context.session.workspace.root.as_os_str().is_empty());
    assert_eq!(context.working_directory, None);
}

#[tokio::test]
async fn list_sessions_and_load_record_hydrate_unified_columns_without_worker_rpc() {
    use talos_storage::Storage;
    use talos_store::session::SessionPageCursor;

    let storage = talos_store::in_memory_storage().await.unwrap();
    let sessions = Arc::new(DatabaseSessionStore::new(storage.clone()).await.unwrap());
    let projects = Arc::new(StorageProjectStore::new(storage.clone()).await.unwrap());
    let service = super::SessionService::new(
        sessions.clone(),
        projects,
        Arc::new(crate::test_support::NoopAgentCoordinator),
    );
    let model = ModelSelection::without_reasoning(ModelRef {
        provider: "anthropic".to_string(),
        id: "global-model".to_string(),
    });
    let mut first = test_session_record("s-first");
    first.conf.model_selection = Some(model.clone());
    first.title = talos_types::DEFAULT_SESSION_TITLE.to_string();
    first.created_at = 100;
    first.last_activity = 100;
    let mut second = test_session_record("s-second");
    second.conf.model_selection = Some(model.clone());
    second.title = "Custom Title".to_string();
    second.pinned = true;
    second.created_at = 200;
    second.last_activity = 200;

    sessions.insert_session_record(&first).await.unwrap();
    sessions.insert_session_record(&second).await.unwrap();

    // Seed active turn, title result, and finished execution turn directly in unified SQLite.
    storage
        .execute(
            "UPDATE sessions SET active_turn_id = 'turn-live',
                binding_json = json_object('session_id', 's-first', 'agent_id', agent_id,
                    'workspace', json_object('workspace_id', workspace_id, 'user_id', user_id, 'root', ''),
                    '_execution_scope', json_object('tree_identity', json_object('type', 'primary'), 'last_activity', 300),
                    '_cleared_context', json_object('tree_identity', json_object('type', 'primary'), 'project_id', NULL, 'working_directory', NULL, 'environment', NULL, 'model_selection', NULL, 'permission_mode', NULL))
             WHERE session_key = 's-first'",
            &[],
        )
        .await
        .unwrap();
    storage
        .execute(
            "INSERT INTO session_title_results(session_id, generation, turn_id, result_json)
             VALUES('s-first', 0, 'turn-1', '{\"outcome\":{\"type\":\"generated\",\"title\":\"Generated Title\"}}')",
            &[],
        )
        .await
        .unwrap();
    storage
        .execute(
            "INSERT INTO execution_events(session_id, generation, turn_id, sequence, event_kind, message_id, message_role)
             VALUES('s-first', 0, 'turn-1', 1, 'messageCompleted', 'msg-1', 'user')",
            &[],
        )
        .await
        .unwrap();
    let settlement = serde_json::to_string(&agent_protocol::AgentExecutionSettlement::Finished {
        missing_registration: None,
        memory_usage: vec![],
        metrics: talos_agent_api::AgentRunMetrics {
            model_rounds: 1,
            usage: talos_types::TokenUsage {
                input_tokens: 10,
                output_tokens: 5,
                total_tokens: 15,
                ..Default::default()
            },
            ..Default::default()
        },
    })
    .unwrap();
    storage
        .execute(
            "INSERT INTO execution_events(session_id, generation, turn_id, sequence, event_kind, settlement_json)
             VALUES('s-first', 0, 'turn-1', 2, 'turnCompleted', ?)",
            &[&settlement],
        )
        .await
        .unwrap();

    let entries = service
        .list_sessions(SessionQuery::default(), false)
        .await
        .unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].session.id, "s-first");
    assert_eq!(entries[0].session.title, "Generated Title");
    assert_eq!(entries[0].session.last_activity, 300_000);
    assert_eq!(entries[0].session.message_count, 2);
    assert_eq!(entries[0].session.usage.tokens.total_tokens, 15);
    assert!(entries[0].has_active_turn);
    assert_eq!(entries[1].session.id, "s-second");
    assert_eq!(entries[1].session.title, "Custom Title");
    assert!(entries[1].session.pinned);
    assert!(!entries[1].has_active_turn);

    let paged = service
        .list_sessions(
            SessionQuery {
                after: Some(SessionPageCursor {
                    timestamp: 300_000,
                    session_id: "s-first".to_string(),
                }),
                limit: Some(1),
                ..Default::default()
            },
            false,
        )
        .await
        .unwrap();
    assert_eq!(paged.len(), 1);
    assert_eq!(paged[0].session.id, "s-second");

    let loaded = service.load_record("s-first").await.unwrap().unwrap();
    assert_eq!(loaded.title, "Generated Title");
    assert_eq!(loaded.message_count, 2);

    let pinned = service
        .patch_session(
            loaded.clone(),
            SessionPatch {
                pinned: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .unwrap();
    assert!(pinned.pinned);
    assert!(
        service
            .load_record("s-first")
            .await
            .unwrap()
            .unwrap()
            .pinned
    );

    let updated = service
        .patch_session(
            pinned.clone(),
            SessionPatch {
                conf: Some(SessionConf {
                    user_permission_mode: Some(UserPermissionMode::AskForApproval),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        updated.conf.user_permission_mode,
        Some(UserPermissionMode::AskForApproval)
    );
    let binding_rows = storage
        .query(
            "SELECT json_extract(binding_json, '$._cleared_context.permission_mode') AS mode FROM sessions WHERE session_key = 's-first'",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(
        binding_rows[0].get_string("mode").as_deref(),
        Some("askForApproval")
    );

    let conflict = service
        .patch_session(
            pinned,
            SessionPatch {
                conf: Some(SessionConf {
                    user_permission_mode: Some(UserPermissionMode::FullAccess),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert!(conflict.is_code(talos_error::ErrorCode::Conflict));
}

#[path = "execution_boundary_tests.rs"]
mod execution_boundary_tests;
