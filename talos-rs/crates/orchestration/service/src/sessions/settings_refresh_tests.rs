use super::*;
use crate::test_support::test_session_record;
use crate::Actor;
use std::sync::Arc;
use talos_agent_api::AgentTurnRef;
use talos_auth::{AuthService, RequestIdentity, UserDto, UserService};
use talos_error::TalosResult;
use talos_store::node::{NodeStore, SqliteNodeStore};
use talos_store::project::SqliteProjectStore;
use talos_store::session::{SessionStore, SqliteSessionStore};
use talos_types::talos::{SessionSource, SessionSourceProvider, SessionSourceType};
use talos_types::{AgentProviderKind, ModelRef, ModelSelection, SessionConf, SessionPatch};

struct RefreshTestAuth;

#[async_trait::async_trait]
impl AuthService for RefreshTestAuth {
    async fn logout(&self, _actor: &RequestIdentity) -> TalosResult<()> {
        Ok(())
    }

    async fn verify_access_token(&self, token: &str) -> TalosResult<RequestIdentity> {
        Ok(RequestIdentity {
            user_id: token.to_string(),
            username: None,
            role: talos_auth::UserRole::User,
            user_type: Default::default(),
            auth_disabled: false,
            access_token: Some(token.to_string()),
        })
    }
}

#[async_trait::async_trait]
impl UserService for RefreshTestAuth {
    async fn get_current_user(&self, actor: &RequestIdentity) -> TalosResult<UserDto> {
        Ok(UserDto {
            user_id: actor.user_id.clone(),
            username: actor
                .username
                .clone()
                .unwrap_or_else(|| actor.user_id.clone()),
            email: None,
            role: actor.role,
            r#type: talos_auth::UserType::Free,
            disabled: false,
            created_at: 0,
            updated_at: 0,
        })
    }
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

fn provider_model(id: &str) -> talos_config::ProviderModelConfig {
    talos_config::ProviderModelConfig {
        name: id.to_string(),
        context_window: 32_768,
        ..talos_config::ProviderModelConfig::new(id)
    }
}

fn config_with_model(provider: &str, model: &str) -> talos_types::TalosConfig {
    let mut config = talos_types::TalosConfig::default();
    config.llm.provider = provider.to_string();
    config.llm.model = model.to_string();
    config.llm.anthropic.models = vec![provider_model(model)];
    config
}

fn session_params(session_id: &str) -> CreateSessionParams {
    CreateSessionParams {
        session_id: Some(session_id.to_owned()),
        source: source(),
        user_id: "user-1".to_owned(),
        provider_kind: AgentProviderKind::Kernel,
        bound_agent_id: None,
        model_selection: None,
        conf: None,
        workspace_id: "default".to_owned(),
        project_id: None,
        current_directory: None,
    }
}

#[tokio::test]
async fn settings_refresh_runs_after_supported_settings_change() {
    use crate::test_support::recording_provider::{RecordingAgentExecution, RecordingProvider};

    let mut config = config_with_model("anthropic", "model-a");
    config.llm.anthropic.models.push(provider_model("model-b"));
    let home = tempfile::tempdir().unwrap();
    config = config.with_runtime_paths(talos_config::TalosPaths::from_home(home.path().into()));
    config.apply_derived_paths();

    let storage = talos_store::in_memory_storage().await.unwrap();
    let sessions = Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap());
    let projects = Arc::new(SqliteProjectStore::new(storage.clone()).await.unwrap());
    let nodes = Arc::new(SqliteNodeStore::new(&storage));
    nodes
        .upsert_local(talos_types::NodeStatus::Enabled, 1)
        .await
        .unwrap();

    let (capabilities, journal, _faults) =
        crate::test_support::runtime::execution_capabilities_with_provider(
            storage.pool().clone(),
            RecordingProvider::new(Arc::new(RecordingAgentExecution::default())),
            Arc::default(),
            crate::SessionMessageQueueService::new(10).unwrap(),
            config.clone(),
            None,
            None,
            None,
        )
        .await;
    let auth = Arc::new(RefreshTestAuth);
    let event_service = Arc::new(crate::TimelineEventService::new(sessions.clone()));
    let service = crate::TalosService::with_execution_capabilities(
        crate::NodeAccess::local(nodes, Default::default()),
        sessions,
        projects,
        event_service,
        config,
        auth.clone(),
        auth,
        capabilities,
    );
    let automation_store = talos_store::SqliteExecutionAutomationStore::new(journal.clone());
    service
        .install_session_automation(
            talos_store::automation::goal_loop::SqliteAutomationStore::new(storage),
        )
        .unwrap();

    let actor = Actor::regular("user-1");
    let session = service
        .sessions()
        .create_session(session_params("refresh-ok"))
        .await
        .unwrap();
    let initial_context = service
        .sessions()
        .build_agent_context(&session, AgentTurnRef::new(&session.id, "turn-1"))
        .await
        .unwrap();
    automation_store
        .register_session(&actor.user_id, &initial_context, false, "peer-old")
        .await
        .unwrap();

    let updated = service
        .patch_session(
            &actor,
            &session.id,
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
    assert_eq!(updated.model_selection.model_ref.id, "model-b");
    let (_, refreshed_context, _, _) = automation_store
        .binding(&session.id)
        .await
        .unwrap()
        .expect("registered automation binding");
    assert_eq!(refreshed_context.model_selection.model_ref.id, "model-b");

    let record = service
        .sessions()
        .load_record(&session.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        service
            .sessions()
            .refresh_settings_binding(&record)
            .await
            .unwrap(),
        crate::turns::SettingsRefreshOutcome::Refreshed
    );
}

#[tokio::test]
async fn settings_refresh_returns_explicit_unsupported_without_execution_capability() {
    let storage = talos_store::in_memory_storage().await.unwrap();
    let sessions = Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap());
    let projects = Arc::new(SqliteProjectStore::new(storage.clone()).await.unwrap());
    let mut record = test_session_record("mgmt-only-refresh");
    record.conf.model_selection = Some(ModelSelection::without_reasoning(ModelRef {
        provider: "anthropic".to_string(),
        id: "global-model".to_string(),
    }));
    sessions.insert_session_record(&record).await.unwrap();

    // Case 1: SessionService without TurnService or environment.
    let bare_service = super::SessionService::new(
        sessions.clone(),
        projects.clone(),
        None,
        &crate::turns::ExecutionCapabilities::default(),
    );
    assert_eq!(
        bare_service
            .refresh_settings_binding(&record)
            .await
            .unwrap(),
        crate::turns::SettingsRefreshOutcome::Unsupported
    );

    // Case 2: Full TalosService with TurnService & environment, but no execution journal/harnesses.
    let mut config = config_with_model("anthropic", "model-a");
    config.llm.anthropic.models.push(provider_model("model-b"));
    let home = tempfile::tempdir().unwrap();
    config = config.with_runtime_paths(talos_config::TalosPaths::from_home(home.path().into()));
    config.apply_derived_paths();
    let history = Arc::new(
        talos_store::SqliteExecutionStore::open(&home.path().join("execution.sqlite"))
            .await
            .unwrap(),
    );
    let manager = Arc::new(
        crate::computer::Manager::new(
            Arc::new(std::sync::RwLock::new(config.clone())),
            Some(home.path().to_owned()),
        )
        .with_execution_history(history),
    );
    let nodes = Arc::new(SqliteNodeStore::new(&storage));
    nodes
        .upsert_local(talos_types::NodeStatus::Enabled, 1)
        .await
        .unwrap();
    let auth = Arc::new(RefreshTestAuth);
    let event_service = Arc::new(crate::TimelineEventService::new(sessions.clone()));
    let service = crate::TalosService::with_execution_capabilities(
        crate::NodeAccess::local(nodes, Default::default()),
        sessions.clone(),
        projects,
        event_service,
        config,
        auth.clone(),
        auth,
        crate::ExecutionCapabilities::with_environment(manager),
    );
    let actor = Actor::regular(&record.user_id);
    let patched = service
        .patch_session(
            &actor,
            &record.id,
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
    assert_eq!(patched.model_selection.model_ref.id, "model-b");
    let reloaded = service
        .sessions()
        .load_record(&record.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        service
            .sessions()
            .refresh_settings_binding(&reloaded)
            .await
            .unwrap(),
        crate::turns::SettingsRefreshOutcome::Unsupported
    );
}

#[tokio::test]
async fn settings_refresh_propagates_backend_failures_regardless_of_wording() {
    use crate::test_support::recording_provider::{RecordingAgentExecution, RecordingProvider};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let mut config = config_with_model("anthropic", "model-a");
    config.llm.anthropic.models.push(provider_model("model-b"));
    let home = tempfile::tempdir().unwrap();
    config = config.with_runtime_paths(talos_config::TalosPaths::from_home(home.path().into()));
    config.apply_derived_paths();

    let storage = talos_store::in_memory_storage().await.unwrap();
    let sessions = Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap());
    let projects = Arc::new(SqliteProjectStore::new(storage.clone()).await.unwrap());
    let nodes = Arc::new(SqliteNodeStore::new(&storage));
    nodes
        .upsert_local(talos_types::NodeStatus::Enabled, 1)
        .await
        .unwrap();

    let calls = Arc::new(AtomicUsize::new(0));
    let (mut capabilities, _journal, _faults) =
        crate::test_support::runtime::execution_capabilities_with_provider(
            storage.pool().clone(),
            RecordingProvider::new(Arc::new(RecordingAgentExecution::default())),
            Arc::default(),
            crate::SessionMessageQueueService::new(10).unwrap(),
            config.clone(),
            None,
            None,
            None,
        )
        .await;
    capabilities.test_faults = Some(Arc::new(
        crate::test_support::runtime::TestExecutionFaults {
            read_state_fault: Some(Arc::new({
                let calls = calls.clone();
                move |_| {
                    let n = calls.fetch_add(1, Ordering::SeqCst);
                    Box::pin(async move {
                        if n == 0 {
                            Ok(None)
                        } else {
                            Err(talos_error::TalosError::new(
                                talos_error::ErrorCode::ServiceUnavailable,
                                "unsupported backend failure: execution store offline",
                            ))
                        }
                    })
                }
            })),
            ..Default::default()
        },
    ));

    let auth = Arc::new(RefreshTestAuth);
    let event_service = Arc::new(crate::TimelineEventService::new(sessions.clone()));
    let service = crate::TalosService::with_execution_capabilities(
        crate::NodeAccess::local(nodes, Default::default()),
        sessions,
        projects,
        event_service,
        config,
        auth.clone(),
        auth,
        capabilities,
    );
    let actor = Actor::regular("user-1");
    let created = service
        .sessions()
        .create_session(session_params("refresh-fail"))
        .await
        .unwrap();

    let error = service
        .patch_session(
            &actor,
            &created.id,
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
        .unwrap_err();
    assert!(error.is_code(talos_error::ErrorCode::ServiceUnavailable));
    assert!(error
        .to_string()
        .contains("unsupported backend failure: execution store offline"));

    let reloaded = service
        .sessions()
        .load_record(&created.id)
        .await
        .unwrap()
        .unwrap();
    let direct_error = service
        .sessions()
        .refresh_settings_binding(&reloaded)
        .await
        .unwrap_err();
    assert!(direct_error.is_code(talos_error::ErrorCode::ServiceUnavailable));
    assert!(direct_error
        .to_string()
        .contains("unsupported backend failure: execution store offline"));
}
