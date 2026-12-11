use async_trait::async_trait;
use opendal::{services::Memory, Operator};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use talos_agent::{
    AgentAdmission, AgentAdmissionPermit, AgentContext, AgentEventPipeline, AgentFuture,
    AgentHarness, AgentInputParams, AgentInterruptParams, AgentProgressEventReceiver,
    AgentRunExecution, AgentRunParams, AgentRunSettlement, AgentRunSettlementReceiver,
    AgentSessionContext,
};
use talos_agent_api::{
    AgentEventPayload, AgentInterruptOutcome, AgentRunMetrics, AgentTurnCompleted, AgentTurnStarted,
};
use talos_auth::{AuthService, RequestIdentity, UserDto, UserRole, UserService};
use talos_config::{InMemoryLlmConfigStore, ProviderModelConfig};
use talos_coordinator::{AgentCoordinator, CoordinatorImpl, WorkerHarnessFactory};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_gateway::{Gateway, ServiceGateway};
use talos_service::TimelineEventService;
use talos_service::{
    Actor, ConfigReloadHook, ConfigReloadPlan, ConfigReloadTrigger, FileService, TalosService,
};
use talos_storage::SqliteStorage;
use talos_store::file::DatabaseFileStore;
use talos_store::migration::run_migrations;
use talos_store::profile::{DatabaseProfileStore, ProfileStore};
use talos_store::project::{ProjectStore, StorageProjectStore};
use talos_store::session::{AgentExecutionStore, DatabaseSessionStore, SessionStore};
use talos_types::talos::SessionSource;
use talos_types::{AgentUserContent, AgentUserInput};
use talos_types::{
    ConfigGetRequest, ConfigPath, ConfigResponse, ConfigUpdateRequest, ConfigValue,
    SessionPatchRequest, StartTurnRequest, TalosConfig, TurnCommandStatus,
};

struct RecordingHandler {
    _journal_home: tempfile::TempDir,
}
struct TestAuthService;

fn test_config_reload_hook(config: TalosConfig) -> ConfigReloadHook {
    let active = Arc::new(std::sync::RwLock::new(config));
    Arc::new(move |trigger| {
        let mut next = active
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        match trigger {
            ConfigReloadTrigger::Llm(llm) => next.llm = *llm,
            ConfigReloadTrigger::WebSearch(web_search) => {
                next.agent.kernel.tools.web_search = *web_search;
            }
            ConfigReloadTrigger::Explicit => {}
        }
        let active = active.clone();
        Ok(ConfigReloadPlan::new(move || {
            *active
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = next;
        }))
    })
}

impl AgentHarness for RecordingHandler {
    fn start(&self, params: AgentRunParams) -> AgentFuture<'_, TalosResult<AgentRunExecution>> {
        Box::pin(async move {
            let identity = params.context.identity();
            let (pipeline, _sink, progress_rx) = AgentEventPipeline::fresh(identity);
            let mut admission_events = vec![
                pipeline
                    .record(AgentEventPayload::TurnStarted(AgentTurnStarted {}))
                    .await?,
            ];
            admission_events.extend(pipeline.record_user_message(params.input).await?);
            let terminal = pipeline
                .record(AgentEventPayload::TurnCompleted(AgentTurnCompleted {
                    stop_reason: talos_agent_api::AgentStopReason::EndTurn,
                }))
                .await?;
            let (settlement_tx, settlement_rx) = tokio::sync::oneshot::channel();
            Ok(AgentRunExecution {
                admission: AgentAdmission {
                    events: admission_events,
                    permit: AgentAdmissionPermit::new(async move {
                        settlement_tx
                            .send(Ok(AgentRunSettlement::Finished {
                                result: Ok(()),
                                event: terminal,
                                metrics: AgentRunMetrics::default(),
                            }))
                            .map_err(|_| {
                                talos_error::TalosError::new(
                                    talos_error::ErrorCode::InternalError,
                                    "test receiver",
                                )
                            })?;
                        Ok(())
                    }),
                },
                events: AgentProgressEventReceiver::new(progress_rx),
                settlement: AgentRunSettlementReceiver::new(settlement_rx),
            })
        })
    }
    fn submit_input(
        &self,
        _params: AgentInputParams,
    ) -> AgentFuture<'_, TalosResult<AgentAdmission>> {
        Box::pin(async { unreachable!("gateway test does not submit live input") })
    }
    fn interrupt(
        &self,
        _params: AgentInterruptParams,
    ) -> AgentFuture<'_, TalosResult<AgentInterruptOutcome>> {
        Box::pin(async { Ok(AgentInterruptOutcome::Cancelled) })
    }
    fn compact_session(
        &self,
        _params: AgentContext,
    ) -> AgentFuture<'_, TalosResult<AgentRunExecution>> {
        Box::pin(async { unreachable!("gateway test does not compact Sessions") })
    }
    fn clear_session(
        &self,
        _params: AgentSessionContext,
        _expected: talos_types::SessionHistoryCursor,
    ) -> AgentFuture<'_, TalosResult<()>> {
        Box::pin(async { Ok(()) })
    }
    fn close_session(
        &self,
        _params: AgentSessionContext,
        _expected: talos_types::SessionHistoryCursor,
    ) -> AgentFuture<'_, TalosResult<()>> {
        Box::pin(async { Ok(()) })
    }
    fn shutdown(&self, _timeout: Duration) -> AgentFuture<'_, TalosResult<()>> {
        Box::pin(async { Ok(()) })
    }
}

async fn test_worker_coordinator(
    config: &TalosConfig,
    storage: &SqliteStorage,
    store: Arc<DatabaseSessionStore>,
    agent_id: &str,
    harness: Arc<dyn AgentHarness>,
    journal: Arc<talos_store::execution::WorkerExecutionStore>,
) -> Arc<CoordinatorImpl> {
    let nodes = Arc::new(talos_store::node::DatabaseAgentNodeStore::new(storage));
    talos_service::AgentNodeService::new(nodes.clone())
        .register_embedded(true)
        .await
        .unwrap();
    let router = talos_router::RouterImpl::new();
    talos_router::Router::add_binding(
        &router,
        talos_router::Binding {
            id: "test-default".into(),
            agent_id: agent_id.into(),
            rule: talos_router::MatchRule::Default,
            priority: 0,
        },
    )
    .await
    .unwrap();
    let coordinator = Arc::new(CoordinatorImpl::new(Arc::new(router), store, nodes));
    let settings = talos_service::ConfigService::new(
        Arc::new(InMemoryLlmConfigStore::new(config.llm.clone())),
        Arc::new(tokio::sync::RwLock::new(())),
        test_config_reload_hook(config.clone()),
    );
    let environment = Arc::new(
        talos_service::WorkerEnvironmentService::new(
            Arc::new(std::sync::RwLock::new(config.clone())),
            Some(std::env::temp_dir()),
        )
        .with_worktrees(Arc::new(talos_service::WorkerWorktreeService::new(
            journal.clone(),
            config.talos_paths().talos_home.clone(),
        )))
        .with_execution_history(journal.clone())
        .with_config_service(settings),
    );
    let local_harness: Arc<dyn AgentHarness> =
        Arc::new(talos_agent::LocalExecutionHarness::new(harness, journal));
    let registered_agent = agent_id.to_owned();
    let harness_factory: WorkerHarnessFactory = Arc::new(move |requested_agent| {
        if requested_agent == registered_agent {
            Ok(local_harness.clone())
        } else {
            Err(TalosError::new(
                ErrorCode::ResourceNotFound,
                "Agent is not registered on this Worker",
            ))
        }
    });
    coordinator
        .register_worker(
            "embedded".into(),
            harness_factory,
            environment,
            vec![agent_protocol::Deployment {
                agent_id: agent_id.into(),
            }],
        )
        .await
        .unwrap();
    coordinator
}

#[async_trait]
impl AuthService for TestAuthService {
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

#[async_trait]
impl UserService for TestAuthService {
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

async fn test_gateway() -> ServiceGateway {
    let config = test_config();
    let (storage, store) = test_session_storage().await;
    let directory = tempfile::tempdir().unwrap();
    let journal = Arc::new(
        talos_store::execution::WorkerExecutionStore::open(&directory.path().join("worker.sqlite"))
            .await
            .unwrap(),
    );
    let harness = Arc::new(RecordingHandler {
        _journal_home: directory,
    });
    let coordinator = test_worker_coordinator(
        &config,
        &storage,
        store.clone(),
        "default",
        harness,
        journal,
    )
    .await;
    test_gateway_with_coordinator(config, storage, store, coordinator).await
}

async fn test_session_storage() -> (Arc<SqliteStorage>, Arc<DatabaseSessionStore>) {
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let migration_dir =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite");
    run_migrations(storage.pool(), &migration_dir)
        .await
        .unwrap();
    let store = Arc::new(DatabaseSessionStore::new(storage.clone()).await.unwrap());
    (storage, store)
}

async fn test_gateway_with_coordinator(
    config: TalosConfig,
    storage: Arc<SqliteStorage>,
    store: Arc<DatabaseSessionStore>,
    coordinator: Arc<dyn AgentCoordinator>,
) -> ServiceGateway {
    let profile_store: Arc<dyn ProfileStore> = Arc::new(DatabaseProfileStore::new(&storage));
    let file_store = Arc::new(DatabaseFileStore::new(&storage));
    let nodes = talos_service::AgentNodeService::new(Arc::new(
        talos_store::node::DatabaseAgentNodeStore::new(&storage),
    ));
    let project_store_impl = Arc::new(StorageProjectStore::new(storage).await.unwrap());
    let session_store: Arc<dyn SessionStore> = store.clone();
    let project_store: Arc<dyn ProjectStore> = project_store_impl.clone();
    let files = Arc::new(
        FileService::new(
            file_store,
            project_store.clone(),
            BTreeMap::from([(
                "local".to_string(),
                Operator::new(Memory::default()).unwrap().finish(),
            )]),
            talos_config::FileStorageConfig::default(),
            std::env::temp_dir().join("talos-test-uploads"),
        )
        .unwrap(),
    );
    let event_service = Arc::new(TimelineEventService::new(store.clone()));
    let auth = Arc::new(TestAuthService);
    let auth_service: Arc<dyn AuthService> = auth.clone();
    let user_service: Arc<dyn UserService> = auth;
    let service = Arc::new(TalosService::new(
        coordinator,
        nodes,
        session_store,
        store.clone() as Arc<dyn AgentExecutionStore>,
        project_store,
        profile_store,
        files,
        event_service,
        config,
        auth_service,
        user_service,
    ));
    ServiceGateway::new(service)
}

#[path = "basic_tests/context_usage_tests.rs"]
mod context_usage_tests;

fn test_config() -> TalosConfig {
    let mut config = TalosConfig::default();
    config.llm.provider = "anthropic".to_string();
    config.llm.model = "claude-3-5-sonnet".to_string();
    config.llm.anthropic.models = vec![ProviderModelConfig {
        reasoning_replay: Default::default(),
        reasoning_efforts: None,
        request_parameters: Default::default(),
        id: config.llm.model.clone(),
        name: "Claude 3.5 Sonnet".to_string(),
        context_window: 32_768,
        reasoning: false,
        reasoning_effort: Default::default(),
        speed: Default::default(),
        input: Vec::new(),
        cost: Default::default(),
    }];
    config
}

fn request_source() -> SessionSource {
    SessionSource::http()
}

#[tokio::test]
async fn gateway_start_turn_delegates_to_service() {
    let gateway = test_gateway().await;
    let response = gateway
        .start_turn(
            &Actor::regular("user-1"),
            request_source(),
            StartTurnRequest {
                agent_id: None,
                git_placement: None,
                node_id: None,
                session_id: "session-1".to_string(),
                input: AgentUserInput {
                    content: vec![AgentUserContent::Text {
                        text: "hello".to_string(),
                    }],
                },
                model_selection: None,
                user_permission_mode: None,
                project_id: None,
                current_directory: None,
                client_request_id: Some("client-1".to_string()),
            },
            Some("client-1".to_string()),
        )
        .await
        .expect("start turn should delegate to application service");

    assert_eq!(response.session_id, "session-1");
    assert_eq!(response.status, TurnCommandStatus::Accepted);
}

#[tokio::test]
async fn gateway_start_turn_rejects_invalid_request() {
    let gateway = test_gateway().await;
    let result = gateway
        .start_turn(
            &Actor::regular("user-1"),
            request_source(),
            StartTurnRequest {
                agent_id: None,
                git_placement: None,
                node_id: None,
                session_id: "session-1".to_string(),
                input: AgentUserInput {
                    content: Vec::new(),
                },
                model_selection: None,
                user_permission_mode: None,
                project_id: None,
                current_directory: None,
                client_request_id: None,
            },
            None,
        )
        .await;

    assert!(result.is_err());
}

#[tokio::test]
async fn gateway_config_allows_authorized_worker_owner() {
    let gateway = test_gateway().await;

    // RecordingHandler grants access to the target Worker environment.
    // Configuration access follows the target Computer authorization.
    let config = gateway
        .get_config(
            &Actor::regular("user-1"),
            ConfigGetRequest {
                node_id: None,
                path: ConfigPath::WebSearch,
            },
        )
        .await
        .expect("authorized owner should read Worker config");
    assert!(matches!(config, ConfigResponse::WebSearch { .. }));

    let expected = Box::<talos_types::WebSearchToolConfig>::default();
    let updated = gateway
        .update_config(
            &Actor::regular("user-1"),
            ConfigUpdateRequest {
                node_id: None,
                value: ConfigValue::WebSearch(expected.clone()),
            },
        )
        .await
        .expect("authorized owner should update Worker config");
    assert_eq!(updated, ConfigResponse::WebSearch { config: expected });
}

#[tokio::test]
async fn gateway_config_allows_authorized_admin_and_auth_disabled() {
    let gateway = test_gateway().await;

    gateway
        .get_config(
            &Actor::regular("admin-1").with_role(UserRole::Admin),
            ConfigGetRequest {
                node_id: None,
                path: ConfigPath::WebSearch,
            },
        )
        .await
        .expect("admin should read global config");

    gateway
        .update_config(
            &Actor::auth_disabled(),
            ConfigUpdateRequest {
                node_id: None,
                value: ConfigValue::WebSearch(Box::default()),
            },
        )
        .await
        .expect("auth-disabled mode should update global config");
}

#[tokio::test]
async fn gateway_config_allows_regular_owner() {
    let gateway = test_gateway().await;

    gateway
        .get_config(
            &Actor::regular("user-1"),
            ConfigGetRequest {
                node_id: None,
                path: ConfigPath::WebSearch,
            },
        )
        .await
        .expect("local users should read instance config");
}

#[tokio::test]
async fn gateway_patch_session_rejects_missing_session_id() {
    let gateway = test_gateway().await;
    let result = gateway
        .patch_session(
            &Actor::regular("user-1"),
            SessionPatchRequest {
                session_id: String::new(),
                conf: None,
                current_directory: None,
                pinned: None,
            },
        )
        .await;

    assert!(result
        .as_ref()
        .is_err_and(|error| error.is_code(talos_error::ErrorCode::InvalidRequest)));
}

#[tokio::test]
async fn gateway_start_is_available() {
    let gateway = test_gateway().await;
    gateway.start().await.expect("gateway should start");
}
