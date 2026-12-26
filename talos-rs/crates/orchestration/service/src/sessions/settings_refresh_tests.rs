use super::*;
use crate::test_support::test_session_record;
use crate::Actor;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use talos_agent_api::AgentTurnRef;
use talos_auth::{AuthService, RequestIdentity, UserDto, UserService};
use talos_error::TalosResult;
use talos_store::node::{NodeStore, SqliteNodeStore};
use talos_store::project::SqliteProjectStore;
use talos_store::session::{SessionStore, SqliteSessionStore};
use talos_types::talos::{SessionSource, SessionSourceProvider, SessionSourceType};
use talos_types::{
    AgentProviderKind, AgentUserContent, AgentUserInput, ModelRef, ModelSelection, SessionConf,
    SessionPatch, StartTurnRequest,
};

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

async fn setup_full_service(
    faults: Option<crate::test_support::runtime::TestExecutionFaults>,
) -> (
    tempfile::TempDir,
    crate::TalosService,
    talos_store::SqliteExecutionAutomationStore,
) {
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

    let (mut capabilities, journal, _faults) =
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
    capabilities.test_fixture_mut().test_faults = faults.map(Arc::new);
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
    )
    .unwrap();
    let automation_store = talos_store::SqliteExecutionAutomationStore::new(journal);
    service
        .install_session_automation(
            talos_store::automation::goal_loop::SqliteAutomationStore::new(storage),
        )
        .unwrap();
    (home, service, automation_store)
}

#[tokio::test]
async fn settings_refresh_runs_after_supported_settings_change() {
    let (_home, service, automation_store) = setup_full_service(None).await;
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
            .refresh_session_settings_binding(&record)
            .await
            .unwrap(),
        crate::turns::SettingsRefreshOutcome::Refreshed
    );
    assert_eq!(
        service
            .turns()
            .refresh_settings_binding(&record)
            .await
            .unwrap(),
        crate::turns::SettingsRefreshOutcome::Refreshed
    );
}

#[tokio::test]
async fn start_turn_patch_refreshes_binding_on_success_and_preserves_it_on_placement_failure() {
    let (_home, service, automation_store) = setup_full_service(None).await;
    let actor = Actor::regular("user-1");

    // 1. Successful start_turn with patched model_selection updates the registered binding.
    let s1 = service
        .sessions()
        .create_session(session_params("refresh-start-ok"))
        .await
        .unwrap();
    let initial_s1 = service
        .sessions()
        .build_agent_context(&s1, AgentTurnRef::new(&s1.id, "turn-0"))
        .await
        .unwrap();
    automation_store
        .register_session(&actor.user_id, &initial_s1, false, "peer-old")
        .await
        .unwrap();

    service
        .start_turn(
            &actor,
            source(),
            StartTurnRequest {
                session_id: s1.id.clone(),
                provider_kind: None,
                node_id: None,
                input: AgentUserInput {
                    content: vec![AgentUserContent::Text {
                        text: "hello".into(),
                    }],
                },
                model_selection: Some(ModelSelection::without_reasoning(ModelRef {
                    provider: "anthropic".to_string(),
                    id: "model-b".to_string(),
                })),
                user_permission_mode: None,
                project_id: None,
                current_directory: None,
                git_placement: None,
                client_request_id: None,
            },
            None,
        )
        .await
        .unwrap();
    let (_, refreshed_s1, _, _) = automation_store
        .binding(&s1.id)
        .await
        .unwrap()
        .expect("registered automation binding");
    assert_eq!(refreshed_s1.model_selection.model_ref.id, "model-b");
    service.drain_execution_delivery().await;

    // 2. A rejected Git placement must leave both settings and automation unchanged.
    let (_home2, service2, automation_store2) = setup_full_service(None).await;
    let s2 = service2
        .sessions()
        .create_session(session_params("refresh-start-fail"))
        .await
        .unwrap();
    let initial_s2 = service2
        .sessions()
        .build_agent_context(&s2, AgentTurnRef::new(&s2.id, "turn-0"))
        .await
        .unwrap();
    automation_store2
        .register_session(&actor.user_id, &initial_s2, false, "peer-old")
        .await
        .unwrap();

    let err = service2
        .start_turn(
            &actor,
            source(),
            StartTurnRequest {
                session_id: s2.id.clone(),
                provider_kind: None,
                node_id: None,
                input: AgentUserInput {
                    content: vec![AgentUserContent::Text {
                        text: "hello".into(),
                    }],
                },
                model_selection: Some(ModelSelection::without_reasoning(ModelRef {
                    provider: "anthropic".to_string(),
                    id: "model-b".to_string(),
                })),
                user_permission_mode: None,
                project_id: None,
                current_directory: None,
                git_placement: Some(talos_types::GitPlacement::CheckoutBranch {
                    name: "nonexistent".into(),
                }),
                client_request_id: None,
            },
            None,
        )
        .await
        .unwrap_err();
    assert!(!err.is_code(talos_error::ErrorCode::ActiveTurnRunning));
    let persisted_s2 = service2
        .sessions()
        .load_record(&s2.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(persisted_s2.conf, s2.conf);
    let (_, unchanged, _, _) = automation_store2
        .binding(&s2.id)
        .await
        .unwrap()
        .expect("registered automation binding after placement failure");
    assert_eq!(unchanged.model_selection, initial_s2.model_selection);
}

#[tokio::test]
async fn noop_and_pin_only_patches_skip_settings_refresh() {
    let (_home, service, automation_store) = setup_full_service(None).await;
    let actor = Actor::regular("user-1");
    let session = service
        .sessions()
        .create_session(session_params("refresh-skip"))
        .await
        .unwrap();
    let initial_context = service
        .sessions()
        .build_agent_context(&session, AgentTurnRef::new(&session.id, "turn-0"))
        .await
        .unwrap();
    automation_store
        .register_session(&actor.user_id, &initial_context, false, "peer-old")
        .await
        .unwrap();

    service
        .patch_session(&actor, &session.id, SessionPatch::default())
        .await
        .unwrap();
    let pinned = service
        .patch_session(
            &actor,
            &session.id,
            SessionPatch {
                pinned: Some(true),
                ..SessionPatch::default()
            },
        )
        .await
        .unwrap();
    assert!(pinned.pinned);
    let (_, _, _, peer) = automation_store
        .binding(&session.id)
        .await
        .unwrap()
        .expect("registered automation binding");
    assert_eq!(peer, "peer-old");
    assert!(service
        .turns()
        .session_gate()
        .active_binding(&session.id)
        .is_err());

    // Contrast: a real settings change refreshes the binding and replaces `peer-old`.
    service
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
    let (_, refreshed_context, _, refreshed_peer) = automation_store
        .binding(&session.id)
        .await
        .unwrap()
        .expect("registered automation binding");
    assert_eq!(refreshed_context.model_selection.model_ref.id, "model-b");
    assert_ne!(refreshed_peer, "peer-old");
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

    // Case 1: Bare TalosService without TurnService environment or execution runtime.
    let auth = Arc::new(RefreshTestAuth);
    let bare_service = crate::TalosService::new(
        crate::NodeAccess::local(Arc::new(SqliteNodeStore::new(&storage)), Default::default()),
        sessions.clone(),
        projects.clone(),
        Arc::new(crate::TimelineEventService::new(sessions.clone())),
        talos_types::TalosConfig::default(),
        auth.clone(),
        auth.clone(),
    );
    assert_eq!(
        bare_service
            .refresh_session_settings_binding(&record)
            .await
            .unwrap(),
        crate::turns::SettingsRefreshOutcome::Unsupported
    );
    assert_eq!(
        bare_service
            .turns()
            .refresh_settings_binding(&record)
            .await
            .unwrap(),
        crate::turns::SettingsRefreshOutcome::Unsupported
    );

    // Case 2: Management-only TalosService with environment, but no execution journal/harnesses.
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
    let event_service = Arc::new(crate::TimelineEventService::new(sessions.clone()));
    let service = crate::TalosService::with_execution_capabilities(
        crate::NodeAccess::local(nodes.clone(), Default::default()),
        sessions.clone(),
        projects.clone(),
        event_service,
        config.clone(),
        auth.clone(),
        auth.clone(),
        crate::ExecutionCapabilities::with_environment(manager),
    )
    .unwrap();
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
            .refresh_session_settings_binding(&reloaded)
            .await
            .unwrap(),
        crate::turns::SettingsRefreshOutcome::Unsupported
    );

    // Case 3: Execution capabilities present, but environment is None.
    let (mut no_env_caps, _journal, _faults) =
        crate::test_support::runtime::execution_capabilities_with_provider(
            storage.pool().clone(),
            crate::test_support::recording_provider::RecordingProvider::new(Arc::new(
                crate::test_support::recording_provider::RecordingAgentExecution::default(),
            )),
            Arc::default(),
            crate::SessionMessageQueueService::new(10).unwrap(),
            config.clone(),
            None,
            None,
            None,
        )
        .await;
    no_env_caps.test_fixture_mut().environment = None;
    let no_env_service = crate::TalosService::with_execution_capabilities(
        crate::NodeAccess::local(nodes, Default::default()),
        sessions.clone(),
        projects,
        Arc::new(crate::TimelineEventService::new(sessions)),
        config,
        auth.clone(),
        auth,
        no_env_caps,
    )
    .unwrap();
    assert_eq!(
        no_env_service
            .refresh_session_settings_binding(&reloaded)
            .await
            .unwrap(),
        crate::turns::SettingsRefreshOutcome::Unsupported
    );
    assert_eq!(
        no_env_service
            .turns()
            .refresh_settings_binding(&reloaded)
            .await
            .unwrap(),
        crate::turns::SettingsRefreshOutcome::Unsupported
    );
}

#[tokio::test]
async fn settings_refresh_propagates_backend_failures_regardless_of_wording() {
    let calls = Arc::new(AtomicUsize::new(0));
    let faults = crate::test_support::runtime::TestExecutionFaults {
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
    };
    let (_home, service, _automation_store) = setup_full_service(Some(faults)).await;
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
        .refresh_session_settings_binding(&reloaded)
        .await
        .unwrap_err();
    assert!(direct_error.is_code(talos_error::ErrorCode::ServiceUnavailable));
    assert!(direct_error
        .to_string()
        .contains("unsupported backend failure: execution store offline"));
}

#[tokio::test]
async fn prepared_patch_rechecks_settings_after_a_competing_write() {
    let (_home, service, _) = setup_full_service(None).await;
    let sessions = service.sessions();
    let original = sessions
        .create_session(session_params("stale-settings"))
        .await
        .unwrap();
    let model_patch = SessionPatch {
        conf: Some(SessionConf {
            model_selection: Some(ModelSelection::without_reasoning(ModelRef {
                provider: "anthropic".into(),
                id: "model-b".into(),
            })),
            ..Default::default()
        }),
        ..Default::default()
    };
    let prepared = sessions
        .prepare_session_patch(original.clone(), model_patch)
        .await
        .unwrap();
    let concurrent = SessionPatch {
        conf: Some(SessionConf {
            user_permission_mode: Some(talos_types::UserPermissionMode::AskForApproval),
            ..Default::default()
        }),
        ..Default::default()
    };
    let committed = sessions
        .patch_session(original, concurrent)
        .await
        .unwrap()
        .unwrap();
    assert!(sessions
        .commit_session_patch(prepared)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::Conflict));
    let current = sessions
        .load_record(&committed.record.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(current.conf, committed.record.conf);
}

#[tokio::test]
async fn clear_waiting_for_computer_admission_does_not_exclude_other_session_updates() {
    let (_home, service, _) = setup_full_service(None).await;
    let actor = Actor::regular("user-1");
    service
        .sessions()
        .create_session(session_params("clear-wait"))
        .await
        .unwrap();
    let computer = service
        .execution_gate
        .for_key(talos_types::LOCAL_COMPUTER_ID);
    let admission = computer.read().await;
    let clear = tokio::spawn({
        let service = service.clone();
        async move { service.clear_session(&actor, "clear-wait").await }
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        // Tokio queues a writer ahead of later readers. The Clear is now
        // waiting for admission, so a concurrent settings update can finish.
        while computer.try_read().is_ok() {
            tokio::task::yield_now().await;
        }
        let _other_session_update = service.automation().unwrap().write_lock().await;
    })
    .await
    .expect("Clear must wait for Computer admission before excluding automation");
    drop(admission);
    tokio::time::timeout(std::time::Duration::from_secs(5), clear)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn disconnected_settings_refresh_allows_scan_to_finish_and_keeps_admission_until_commit() {
    let (_home, service, store) = setup_full_service(None).await;
    let actor = Actor::regular("user-1");
    let id = "refresh-disconnect";
    let session = service
        .sessions()
        .create_session(session_params(id))
        .await
        .unwrap();
    let initial = service
        .sessions()
        .build_agent_context(&session, AgentTurnRef::new(id, "initial"))
        .await
        .unwrap();
    store
        .register_session(&actor.user_id, &initial, false, "peer-old")
        .await
        .unwrap();
    let computer = service
        .execution_gate
        .for_key(talos_types::LOCAL_COMPUTER_ID);
    let mutations = &service.automation().unwrap().mutations;
    let scan = mutations.read().await;
    let patch = tokio::spawn({
        let service = service.clone();
        async move {
            service
                .patch_session(
                    &actor,
                    id,
                    SessionPatch {
                        conf: Some(SessionConf {
                            model_selection: Some(ModelSelection::without_reasoning(ModelRef {
                                provider: "anthropic".into(),
                                id: "model-b".into(),
                            })),
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                )
                .await
        }
    });
    let pending = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        // Wait until refresh queues for the exclusive automation guard.
        while mutations.try_read().is_ok() {
            tokio::task::yield_now().await;
        }
        service.turns().queue.lock_dispatch(id).await
    })
    .await
    .expect("a scan must still be able to reserve pending input");
    drop(scan);
    patch.abort();
    assert!(patch.await.unwrap_err().is_cancelled());
    let mut drain = std::pin::pin!(service.drain_execution_delivery());
    assert!(futures_util::poll!(&mut drain).is_pending());
    assert!(computer.try_read().is_err());
    assert!(mutations.try_read().is_err());
    assert!(service.turns().session_gate().is_reserved(id));
    drop(pending);
    tokio::time::timeout(std::time::Duration::from_secs(5), drain)
        .await
        .expect("binding refresh must finish once dispatch is free");
    assert!(computer.try_write().is_ok());
    assert!(mutations.try_write().is_ok());
    assert!(!service.turns().session_gate().is_reserved(id));
    let (_, refreshed, _, _) = store.binding(id).await.unwrap().unwrap();
    assert_eq!(refreshed.model_selection.model_ref.id, "model-b");
}
