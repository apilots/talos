use super::*;
use async_trait::async_trait;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{Request, StatusCode};
use axum::response::IntoResponse;
use axum::Json;
use serde::Deserialize;
use serde_json::Value;
use talos_agent::{
    AgentAdmission, AgentContext, AgentInputParams, AgentInterruptParams, AgentRunExecution,
    AgentRunParams, AgentSessionContext,
};
use talos_agent_api::{
    AgentEvent as CanonicalAgentEvent, AgentEventPayload as CanonicalAgentEventPayload,
    AgentInterruptOutcome, AgentTurnRef,
};
use talos_auth::{AuthService, RequestIdentity, UserDto, UserService};
use talos_config::{ConfigStore, InMemoryLlmConfigStore};
use talos_error::{TalosError, TalosResult};
use talos_service::coordinator::AgentCoordinator;
use talos_service::TalosService;
use talos_service::TimelineEventService;
use talos_store::project::SqliteProjectStore;
use talos_store::session::SqliteSessionStore;
use talos_types::talos::TokenUsage;
use talos_types::{
    DynamicToolResultParams, ModelInfo, PendingUserAction, SessionListRequest, UserActionParams,
    UserActionState,
};
use tower::util::ServiceExt;

use crate::server::message_queue::{add_queued_message_handler, list_message_queue_handler};
use crate::server::misc::{get_config_handler, get_llm_handler, put_config_handler};

#[path = "tests/support.rs"]
mod support;
use support::*;

fn expect_success<T>(response: talos_types::ApiResponse<T>) -> T {
    match response {
        talos_types::ApiResponse::Success { data } => data,
        talos_types::ApiResponse::Error { error } => {
            panic!("expected success response, got error: {error:?}")
        }
    }
}

fn pending_dynamic_action(action_id: &str, call_id: &str, tool_name: &str) -> PendingUserAction {
    PendingUserAction {
        action_id: action_id.to_string(),
        call_id: call_id.to_string(),
        item_id: None,
        state: UserActionState::Pending,
        params: UserActionParams::DynamicToolResult(DynamicToolResultParams {
            tool_name: tool_name.to_string(),
        }),
    }
}

#[derive(Deserialize)]
struct RejectionQuery {
    limit: u32,
}

async fn json_rejection_handler(Json(_body): Json<serde_json::Value>) {}

async fn query_rejection_handler(Query(query): Query<RejectionQuery>) {
    let _ = query.limit;
}

async fn path_rejection_handler(Path(_id): Path<u64>) {}

async fn assert_structured_invalid_request(response: axum::response::Response) {
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body should be readable");
    let payload: Value = serde_json::from_slice(&body).expect("payload should be valid json");
    assert_eq!(
        payload,
        serde_json::json!({
            "status": "error",
            "error": {
                "code": "invalidRequest",
                "message": "The request could not be parsed. Check its JSON, query parameters, and path values.",
                "localization": null
            }
        })
    );
}

#[tokio::test]
async fn v1_extractor_rejections_are_structured() {
    let app = Router::new()
        .route("/v1/json", post(json_rejection_handler))
        .route("/v1/query", get(query_rejection_handler))
        .route("/v1/path/:id", get(path_rejection_handler))
        .layer(middleware::from_fn(errors::normalize_extractor_rejection));

    let malformed_json = post_json(app.clone(), "/v1/json", "{", None).await;
    assert_structured_invalid_request(malformed_json).await;
    for uri in ["/v1/query?limit=invalid", "/v1/path/invalid"] {
        assert_structured_invalid_request(get_response(app.clone(), uri).await).await;
    }
}

fn test_model_info() -> ModelInfo {
    ModelInfo::from_provider_model(
        "bailian",
        talos_types::ProviderModelConfig {
            name: "Qwen Plus".to_string(),
            context_window: 32_768,
            reasoning: true,
            input: vec![talos_types::ModelInputKind::Text],
            ..talos_types::ProviderModelConfig::new("qwen-plus")
        },
    )
}

fn test_config() -> talos_types::TalosConfig {
    let mut config = talos_types::TalosConfig::default();
    let workspace_root =
        std::env::temp_dir().join(format!("talos-http-test-{}", uuid::Uuid::new_v4()));
    config = config.with_workspace_definition(talos_config::WorkspaceDefinition::new(
        talos_config::DEFAULT_WORKSPACE_ID,
        workspace_root,
    ));
    config.llm.provider = "bailian".to_string();
    config.llm.model = "qwen-plus".to_string();
    config.llm.bailian.models = vec![test_model_info().model];
    config
}

fn isolated_test_config() -> (talos_types::TalosConfig, std::path::PathBuf) {
    let config = test_config();
    let workspace_dir = config
        .workspace_root_prefix(config.default_workspace_id())
        .unwrap();
    std::fs::create_dir_all(&workspace_dir).expect("workspace dir should exist");
    (config, workspace_dir)
}

struct TestStateConfig {
    timeline_events: Vec<CanonicalAgentEvent>,
    project_store: Option<Arc<dyn talos_store::project::ProjectStore>>,
    execution_projects: Vec<talos_store::project::ProjectRecord>,
    base_config: talos_types::TalosConfig,
    auth_disabled: bool,
    lifecycle: Arc<ServerLifecycle>,
    config_store: Option<Arc<dyn ConfigStore>>,
    plugins: Option<talos_service::manager::plugins::PluginManagerService>,
    execution_fixture: Option<ExecutionEventFixture>,
    held_turn: Option<Arc<tokio::sync::Notify>>,
    nodes: Option<talos_service::NodeAccess>,
}

impl Default for TestStateConfig {
    fn default() -> Self {
        Self {
            timeline_events: Vec::new(),
            project_store: None,
            execution_projects: Vec::new(),
            base_config: test_config(),
            auth_disabled: false,
            lifecycle: Arc::new(ServerLifecycle::new()),
            config_store: None,
            plugins: None,
            execution_fixture: None,
            held_turn: None,
            nodes: None,
        }
    }
}

async fn build_test_state(config: TestStateConfig) -> Arc<HttpApiState> {
    state_with_store(config).await.0
}

async fn state_with_store(config: TestStateConfig) -> (Arc<HttpApiState>, Arc<SqliteSessionStore>) {
    let (state, store, _) = state_with_journal(config).await;
    (state, store)
}

async fn state_with_journal(
    mut config: TestStateConfig,
) -> (
    Arc<HttpApiState>,
    Arc<SqliteSessionStore>,
    Arc<talos_store::SqliteExecutionStore>,
) {
    let _ = test_session_store;
    let (auth_service, user_service) = test_auth_services();
    let execution_directory = tempfile::tempdir().unwrap();
    let execution_db = execution_directory.path().join("execution.db");
    let execution_store = Arc::new(
        talos_store::SqliteExecutionStore::open(&execution_db)
            .await
            .unwrap(),
    );
    let storage = Arc::new(talos_storage::SqliteStorage::from_pool(
        talos_store::test_fixtures::pool(&execution_store).clone(),
    ));
    let node_store = Arc::new(talos_store::node::SqliteNodeStore::new(&storage));
    talos_store::node::NodeStore::upsert_local(
        node_store.as_ref(),
        talos_types::NodeStatus::Enabled,
        chrono::Utc::now().timestamp(),
    )
    .await
    .unwrap();
    let default_nodes = talos_service::NodeAccess::local(node_store, Default::default());
    let store = Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap());
    let nodes = config.nodes.unwrap_or(default_nodes);
    let event_service = Arc::new(TimelineEventService::new());
    let project_store = match config.project_store {
        Some(store) => store,
        None => Arc::new(SqliteProjectStore::new(storage.clone()).await.unwrap()),
    };
    let config_store = config
        .config_store
        .unwrap_or_else(|| Arc::new(InMemoryLlmConfigStore::new(config.base_config.llm.clone())));
    let memory = talos_service::workspace::MemoryService::new(
        config.base_config.clone(),
        Arc::new(talos_store::memory::MemoryStore::in_memory().await.unwrap()),
    )
    .unwrap();
    memory.rebuild_known_scopes().await.unwrap();
    let reload_hook = test_config_reload_hook(config.base_config.clone());
    let plugins = config.plugins.unwrap_or_else(|| {
        talos_service::manager::plugins::PluginManagerService::new(
            config.base_config.agent.kernel.plugins.clone(),
            config.base_config.agent.kernel.skills.clone(),
        )
    });
    let config_service = talos_service::config::ConfigService::new(
        config_store,
        plugins.execution_gate(),
        reload_hook,
    );
    let files = test_file_service(&execution_db, config.base_config.storage.files.clone()).await;
    let execution_project_store = SqliteProjectStore::new(storage).await.unwrap();
    for project in config.execution_projects {
        talos_store::project::ProjectStore::create_project(
            &execution_project_store,
            &project.project_id,
            &project.user_id,
            &project.name,
            &project.directory,
            project.created_at,
        )
        .await
        .unwrap();
    }
    let has_initial_usage = config.execution_fixture.is_none() && config.timeline_events.is_empty();
    talos_store::session::SessionStore::insert_session_record(
        store.as_ref(),
        &talos_store::session::SessionRecord {
            session_kind: talos_types::SessionKind::Standard,
            id: "mock-session".to_string(),
            provider_kind: talos_types::AgentProviderKind::Kernel,
            bound_agent_id: None,
            tree_root_session_id: None,
            workspace_id: "default".to_string(),
            title: talos_types::DEFAULT_SESSION_TITLE.to_string(),
            user_id: "static-token".to_string(),
            source_type: talos_types::talos::SessionSourceType::Http,
            source_provider: talos_types::talos::SessionSourceProvider::Http,
            environment: None,
            created_at: 0,
            last_activity: 0,
            message_count: u64::from(has_initial_usage),
            latest_turn_seq: 0,
            usage: if has_initial_usage {
                talos_types::SessionUsage {
                    tokens: TokenUsage {
                        input_tokens: 100,
                        output_tokens: 20,
                        total_tokens: 120,
                        ..TokenUsage::default()
                    },
                    context: talos_types::ContextUsage::new(80, 128_000, 120_000, 3),
                }
            } else {
                Default::default()
            },
            conf: talos_types::SessionConf {
                model_selection: Some(talos_types::ModelSelection::without_reasoning(
                    talos_types::ModelRef {
                        provider: "bailian".to_string(),
                        id: "qwen-plus".to_string(),
                    },
                )),
                ..Default::default()
            },
            project_id: None,
            current_directory: None,
            pinned: false,
        },
    )
    .await
    .unwrap();
    if !config.timeline_events.is_empty() {
        seed_timeline_fixture(
            &execution_store,
            &config.base_config,
            config.timeline_events,
        )
        .await;
    }
    if let Some(fixture) = config.execution_fixture.take() {
        seed_execution_fixture(&execution_store, &config.base_config, fixture).await;
    }
    let harness = http_fixture_harness(execution_store.clone(), config.held_turn);
    let execution_config =
        config
            .base_config
            .clone()
            .with_runtime_paths(talos_config::TalosPaths::from_home(
                execution_directory.path().to_owned(),
            ));
    let queue = talos_service::agent::message_queue::SessionMessageQueueService::new(
        execution_config
            .agent
            .message_queue
            .max_messages_per_session,
    )
    .unwrap();
    let (queue_engine, queue_coordinator_id, _) =
        talos_service::execution::ExecutionEngine::with_provider_harnesses(
            talos_types::LOCAL_COMPUTER_ID.into(),
            Arc::new(std::sync::RwLock::new(execution_config)),
            vec![(
                talos_types::AgentProviderKind::Kernel,
                None,
                harness.clone(),
            )],
        )
        .test_automation_engine(queue, execution_store.clone(), Arc::new(|_| Ok(())))
        .unwrap();
    let coordinator = Arc::new(TestAgentCoordinator {
        files,
        execution_store: execution_store.clone(),
        queue_engine,
        queue_coordinator_id,
        worktrees: Arc::new(talos_service::workspace::WorktreeService::new(
            execution_store.clone(),
            execution_directory.path().to_owned(),
        )),
        config: config.base_config.clone(),
        memory,
        plugins,
        configuration: config_service,
        harness,
        _execution_directory: execution_directory,
    });
    let app = Arc::new(TalosService::new(
        coordinator,
        nodes,
        store.clone(),
        project_store,
        event_service.clone(),
        config.base_config.clone(),
        auth_service.clone(),
        user_service,
    ));
    (
        Arc::new(HttpApiState::from_service(
            app,
            event_service,
            config.base_config,
            auth_service,
            config.auth_disabled,
            config.lifecycle,
        )),
        store,
        execution_store,
    )
}

async fn state_with_events(events: Vec<CanonicalAgentEvent>) -> Arc<HttpApiState> {
    build_test_state(TestStateConfig {
        timeline_events: events,
        ..Default::default()
    })
    .await
}

async fn test_state(auth_disabled: bool) -> Arc<HttpApiState> {
    build_test_state(TestStateConfig {
        auth_disabled,
        ..Default::default()
    })
    .await
}

async fn test_state_with_config(
    base_config: talos_types::TalosConfig,
    auth_disabled: bool,
) -> Arc<HttpApiState> {
    build_test_state(TestStateConfig {
        base_config,
        auth_disabled,
        ..Default::default()
    })
    .await
}

struct TestAgentCoordinator {
    execution_store: Arc<talos_store::SqliteExecutionStore>,
    files: Arc<talos_service::manager::files::FileService>,
    queue_engine: talos_service::execution::ExecutionEngine,
    queue_coordinator_id: String,
    worktrees: Arc<talos_service::workspace::WorktreeService>,
    config: talos_types::TalosConfig,
    memory: talos_service::workspace::MemoryService,
    plugins: talos_service::manager::plugins::PluginManagerService,
    configuration: talos_service::config::ConfigService,
    harness: Arc<dyn talos_agent::AgentHarness>,
    _execution_directory: tempfile::TempDir,
}

#[async_trait::async_trait]
impl AgentCoordinator for TestAgentCoordinator {
    fn session_gate(&self) -> Option<talos_service::turn::SessionGate> {
        Some(self.queue_engine.session_gate())
    }

    async fn session_harness(
        &self,
        _context: &agent_protocol::AgentSessionContext,
    ) -> TalosResult<Arc<dyn agent_protocol::AgentHarness>> {
        Ok(self.harness.clone())
    }

    async fn message_queue(
        &self,
        context: AgentContext,
        command: agent_protocol::QueueCommand,
    ) -> TalosResult<agent_protocol::QueueReply> {
        let bind: talos_service::execution::LocalResourceBinder =
            Arc::new(|_| Box::pin(async { Ok(Box::new(()) as Box<dyn Send>) }));
        self.queue_engine
            .message_queue_typed(context, &self.queue_coordinator_id, &bind, command)
            .await
    }

    async fn session_subagents(
        &self,
        root: agent_protocol::AgentSessionContext,
        page: talos_types::SessionSubagentsRequest,
    ) -> TalosResult<agent_protocol::ChildPage> {
        self.queue_engine.session_subagents_typed(root, page).await
    }

    async fn automation(
        &self,
        context: AgentContext,
        command: agent_protocol::AutomationCommand,
    ) -> TalosResult<agent_protocol::AutomationReply> {
        let bind: talos_service::execution::LocalResourceBinder =
            Arc::new(|_| Box::pin(async { Ok(Box::new(()) as Box<dyn Send>) }));
        self.queue_engine
            .automation_typed(context, &self.queue_coordinator_id, &bind, command)
            .await
    }

    async fn local_environment(
        &self,
        _node_id: &str,
        _user_id: &str,
    ) -> TalosResult<Arc<dyn talos_service::coordinator::NodeEnvironment>> {
        Ok(Arc::new(
            talos_service::manager::Manager::new(
                Arc::new(std::sync::RwLock::new(self.config.clone())),
                Some(std::env::temp_dir()),
            )
            .with_execution_history(self.execution_store.clone())
            .with_files(Some(self.files.clone()))
            .with_worktrees(self.worktrees.clone())
            .with_config_service(self.configuration.clone())
            .with_memory_service(self.memory.clone())
            .with_plugin_manager(self.plugins.clone()),
        ))
    }

    async fn ensure_new_session_eligible(
        &self,
        _provider_kind: talos_types::AgentProviderKind,
        _bound_agent_id: Option<&str>,
        _user_id: &str,
        target_node_id: Option<&str>,
    ) -> TalosResult<()> {
        if let Some(node_id) = target_node_id {
            if node_id.trim().is_empty() {
                return Err(talos_error::TalosError::new(
                    talos_error::ErrorCode::InvalidRequest,
                    "Node ID cannot be empty",
                ));
            }
            if node_id != talos_types::LOCAL_COMPUTER_ID {
                return Err(talos_error::TalosError::new(
                    talos_error::ErrorCode::ResourceNotFound,
                    "Computer node was not found",
                ));
            }
        }
        Ok(())
    }

    async fn start(&self, params: AgentRunParams) -> TalosResult<AgentRunExecution> {
        // Pre-seeded UserAction continuations have a Harness checkpoint but
        // no live execution reservation. New Turns enter through the execution engine.
        match params.intent {
            agent_protocol::AgentRunIntent::RespondUserAction => self.harness.start(params).await,
            _ => {
                let bind: talos_service::execution::LocalResourceBinder =
                    Arc::new(|_| Box::pin(async { Ok(Box::new(()) as Box<dyn Send>) }));
                self.queue_engine
                    .start_turn(params, &self.queue_coordinator_id, &bind)
                    .await
            }
        }
    }

    async fn submit_input(&self, params: AgentInputParams) -> TalosResult<AgentAdmission> {
        talos_agent::AgentHarness::submit_input(self.harness.as_ref(), params).await
    }

    async fn interrupt(&self, params: AgentInterruptParams) -> TalosResult<AgentInterruptOutcome> {
        talos_agent::AgentHarness::interrupt(self.harness.as_ref(), params).await
    }

    async fn compact_session(&self, params: AgentContext) -> TalosResult<AgentRunExecution> {
        talos_agent::AgentHarness::compact_session(self.harness.as_ref(), params).await
    }
    async fn read_session_events(
        &self,
        params: agent_protocol::AgentSessionEventsParams,
    ) -> TalosResult<agent_protocol::AgentSessionEventsResult> {
        talos_agent::AgentHarness::read_session_events(self.harness.as_ref(), params).await
    }
    async fn read_session_execution_state(
        &self,
        params: AgentSessionContext,
    ) -> TalosResult<Option<agent_protocol::SessionExecutionState>> {
        talos_agent::AgentHarness::read_session_execution_state(self.harness.as_ref(), params).await
    }
    async fn retire_session(
        &self,
        params: AgentSessionContext,
        expected: talos_types::SessionHistoryCursor,
    ) -> TalosResult<()> {
        talos_agent::AgentHarness::retire_session(self.harness.as_ref(), params, expected).await
    }
    async fn clear_session(
        &self,
        params: AgentSessionContext,
        expected_history_cursor: talos_types::SessionHistoryCursor,
    ) -> TalosResult<()> {
        talos_agent::AgentHarness::clear_session(
            self.harness.as_ref(),
            params,
            expected_history_cursor,
        )
        .await
    }

    async fn close_session(
        &self,
        params: AgentSessionContext,
        expected_history_cursor: talos_types::SessionHistoryCursor,
    ) -> TalosResult<()> {
        talos_agent::AgentHarness::close_session(
            self.harness.as_ref(),
            params,
            expected_history_cursor,
        )
        .await
    }
}

#[derive(Default)]
struct FakeAuthService;

impl FakeAuthService {
    fn user_from_actor(actor: &RequestIdentity) -> UserDto {
        UserDto {
            user_id: actor.user_id.clone(),
            username: actor
                .username
                .clone()
                .unwrap_or_else(|| actor.user_id.clone()),
            email: None,
            role: actor.role,
            r#type: talos_auth::UserType::Free,
            disabled: false,
            created_at: 1,
            updated_at: 1,
        }
    }
}

#[async_trait]
impl AuthService for FakeAuthService {
    async fn logout(&self, _actor: &RequestIdentity) -> TalosResult<()> {
        Ok(())
    }

    async fn verify_access_token(&self, token: &str) -> TalosResult<RequestIdentity> {
        self.local_identity(token)
    }

    fn local_identity(&self, token: &str) -> TalosResult<RequestIdentity> {
        if token == "reject" {
            return Err(TalosError::new(
                talos_error::ErrorCode::Unauthenticated,
                "invalid token".to_string(),
            ));
        }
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
impl UserService for FakeAuthService {
    async fn get_current_user(&self, actor: &RequestIdentity) -> TalosResult<UserDto> {
        Ok(Self::user_from_actor(actor))
    }
}

fn test_auth_services() -> (Arc<dyn AuthService>, Arc<dyn UserService>) {
    let service = Arc::new(FakeAuthService);
    let auth_service: Arc<dyn AuthService> = service.clone();
    let user_service: Arc<dyn UserService> = service;
    (auth_service, user_service)
}

fn test_actor() -> super::access::SelectedActor {
    super::access::SelectedActor(super::access::shared_actor(&test_auth()))
}

fn test_auth() -> RequestIdentity {
    RequestIdentity {
        user_id: "static-token".to_string(),
        username: None,
        role: talos_auth::UserRole::User,
        user_type: Default::default(),
        auth_disabled: false,
        access_token: None,
    }
}

#[path = "tests/active_turn.rs"]
mod active_turn;
#[path = "tests/auth_lifecycle.rs"]
mod auth_lifecycle;
#[path = "tests/computers.rs"]
mod computers;
#[path = "tests/events.rs"]
mod events;
#[path = "tests/files.rs"]
mod files;
#[path = "tests/handlers.rs"]
mod handlers;
#[path = "tests/message_queue.rs"]
mod message_queue;
#[path = "tests/messages.rs"]
mod messages;

#[path = "tests/automation.rs"]
mod automation;

#[path = "tests/computer_routing.rs"]
mod computer_routing_tests;

#[derive(Clone)]
struct HttpFixtureProvider {
    held_turn: Option<Arc<tokio::sync::Notify>>,
    store: Arc<talos_store::SqliteExecutionStore>,
    capabilities: agent_protocol::AgentCapabilities,
}

fn http_fixture_harness(
    store: Arc<talos_store::SqliteExecutionStore>,
    held_turn: Option<Arc<tokio::sync::Notify>>,
) -> Arc<dyn talos_agent::AgentHarness> {
    talos_service::create_agent_harness(
        talos_types::AgentProviderKind::Kernel,
        None,
        HttpFixtureProvider {
            held_turn,
            store: store.clone(),
            capabilities: agent_protocol::AgentCapabilities {
                context_compaction: true,
                durable_continuation: true,
                user_actions: vec![
                    agent_protocol::AgentUserActionKind::Question,
                    agent_protocol::AgentUserActionKind::DynamicToolResult,
                ],
                ..Default::default()
            },
        },
        store,
        Default::default(),
    )
}
impl talos_agent::AgentProvider for HttpFixtureProvider {
    type Session = Self;
    fn capabilities(&self) -> &agent_protocol::AgentCapabilities {
        &self.capabilities
    }
    async fn session(
        &self,
        _: AgentSessionContext,
        _: talos_agent::AgentOperationControl,
    ) -> TalosResult<Self> {
        Ok(self.clone())
    }
    async fn shutdown(&self, _: talos_agent::AgentOperationControl) -> TalosResult<()> {
        Ok(())
    }
}
impl talos_agent::AgentSession for HttpFixtureProvider {
    async fn turn(
        &self,
        turn: talos_agent::SessionTurnParams,
    ) -> TalosResult<talos_agent::SessionTurnResult> {
        if let Some(started) = &self.held_turn {
            started.notify_one();
            turn.control.cancellation().requested().await;
            return Err(TalosError::new(
                talos_error::ErrorCode::Cancelled,
                "HTTP fixture Turn cancelled.",
            ));
        }
        mock_provider_turn(turn, self.store.clone()).await
    }
    async fn compact(
        &self,
        _: talos_agent::SessionCompactionParams,
    ) -> TalosResult<talos_agent::SessionCompactionResult> {
        Ok(talos_agent::SessionCompactionResult {
            usage: Default::default(),
        })
    }
    async fn clear(&self, _: talos_agent::AgentOperationControl) -> TalosResult<()> {
        Ok(())
    }
    async fn close(&self, _: talos_agent::AgentOperationControl) -> TalosResult<()> {
        Ok(())
    }
}

fn fixture_command(
    session: &AgentSessionContext,
    turn_id: &str,
    input: talos_agent_api::AgentMessage,
) -> agent_protocol::AgentExecutionCommand {
    let context = agent_protocol::AgentContext {
        tree_identity: talos_types::SessionTreeIdentity::Primary,
        history_cursor: None,
        session: session.clone(),
        turn_id: turn_id.into(),
        project_id: None,
        working_directory: None,
        environment: None,
        model: Some(test_model_info()),
        model_selection: talos_types::ModelSelection::without_reasoning(talos_types::ModelRef {
            provider: "bailian".into(),
            id: "qwen-plus".into(),
        }),
        permission_mode: Default::default(),
    };
    agent_protocol::AgentExecutionCommand::Run {
        params: Box::new(AgentRunParams {
            session_input: None,
            subagent_limit: None,
            command: None,
            automation_origin: None,
            context,
            input,
            intent: agent_protocol::AgentRunIntent::Start,
        }),
    }
}

async fn seed_timeline_fixture(
    execution_store: &talos_store::SqliteExecutionStore,
    config: &talos_types::TalosConfig,
    events: Vec<CanonicalAgentEvent>,
) {
    let session = AgentSessionContext {
        definition: None,
        provider_kind: talos_types::AgentProviderKind::Kernel,
        bound_agent_id: None,
        session_id: "mock-session".into(),
        workspace: config.resolve_workspace("default", "static-token").unwrap(),
    };
    let mut index = 0;
    while index < events.len() {
        let start = index;
        let identity = events[start].identity.clone();
        index += 1;
        while index < events.len() && events[index].identity == identity {
            index += 1;
        }
        let input = talos_agent_api::AgentMessage {
            message_id: format!("fixture-{}", identity.turn_id),
            turn_id: identity.turn_id.clone(),
            role: talos_agent_api::AgentMessageRole::User,
            status: talos_agent_api::AgentMessageStatus::Completed,
            blocks: vec![],
            created_at: 1,
            completed_at: Some(1),
        };
        let command = fixture_command(&session, &identity.turn_id, input);
        let checkpoint = |sequence| agent_protocol::AgentRunCheckpoint {
            last_sequence: sequence,
            messages: vec![],
            metrics: Default::default(),
        };
        execution_store
            .admit(
                &session,
                &command,
                vec![events[start].clone()],
                &checkpoint(1),
            )
            .await
            .unwrap();
        if index > start + 1 {
            let last = &events[index - 1];
            let settlement =
                if matches!(last.payload, CanonicalAgentEventPayload::WaitingForInput(_)) {
                    execution_store
                        .record_waiting_continuation(
                            &session,
                            &identity,
                            last.sequence,
                            &talos_agent_api::AgentContinuationRef {
                                opaque_id: format!("fixture-{}", identity.turn_id),
                            },
                        )
                        .await
                        .unwrap();
                    Some(agent_protocol::AgentExecutionSettlement::WaitingForInput {
                        metrics: Default::default(),
                    })
                } else if last.payload.is_terminal() {
                    Some(agent_protocol::AgentExecutionSettlement::Finished {
                        missing_registration: None,
                        memory_usage: vec![],
                        metrics: Default::default(),
                    })
                } else {
                    None
                };
            execution_store
                .append(
                    &session,
                    events[start + 1..index].to_vec(),
                    &checkpoint(events[index - 1].sequence),
                    settlement,
                )
                .await
                .unwrap();
        }
    }
    let page = execution_store
        .read_events(agent_protocol::AgentSessionEventsParams {
            session: session.clone(),
            after_cursor: None,
            limit: agent_protocol::MAX_EXECUTION_PAGE_EVENTS,
        })
        .await
        .unwrap();
    talos_store::test_fixtures::acknowledge(execution_store, &page)
        .await
        .unwrap();
}

async fn seed_execution_fixture(
    execution_store: &talos_store::SqliteExecutionStore,
    config: &talos_types::TalosConfig,
    fixture: ExecutionEventFixture,
) {
    let events = fixture.events;
    let identity = events.first().unwrap().identity.clone();
    let Some((admission_end, input)) =
        events
            .iter()
            .enumerate()
            .find_map(|(index, event)| match &event.payload {
                CanonicalAgentEventPayload::MessageCompleted(message)
                    if message.role == talos_agent_api::AgentMessageRole::User =>
                {
                    Some((index, message.clone()))
                }
                _ => None,
            })
    else {
        return;
    };
    let session = AgentSessionContext {
        definition: None,
        provider_kind: talos_types::AgentProviderKind::Kernel,
        bound_agent_id: None,
        session_id: "mock-session".into(),
        workspace: config.resolve_workspace("default", "static-token").unwrap(),
    };
    let command = fixture_command(&session, &identity.turn_id, input);
    let mut reducer = agent_protocol::AgentEventReducer::new(identity.clone());
    for event in &events[..=admission_end] {
        reducer.apply(event.clone()).unwrap();
    }
    execution_store
        .admit(
            &session,
            &command,
            events[..=admission_end].to_vec(),
            &reducer.checkpoint(),
        )
        .await
        .unwrap();
    if admission_end + 1 < events.len() {
        for event in &events[admission_end + 1..] {
            reducer.apply(event.clone()).unwrap();
        }
        let settlement = if let Some(continuation) = fixture.continuation {
            execution_store
                .record_waiting_continuation(
                    &session,
                    &identity,
                    events
                        .last()
                        .expect("Execution fixture waiting event")
                        .sequence,
                    &continuation,
                )
                .await
                .unwrap();
            Some(agent_protocol::AgentExecutionSettlement::WaitingForInput {
                metrics: reducer.checkpoint().metrics.clone(),
            })
        } else if events
            .last()
            .is_some_and(|event| event.payload.is_terminal())
        {
            Some(agent_protocol::AgentExecutionSettlement::Finished {
                missing_registration: None,
                memory_usage: vec![],
                metrics: reducer.checkpoint().metrics.clone(),
            })
        } else {
            None
        };
        execution_store
            .append(
                &session,
                events[admission_end + 1..].to_vec(),
                &reducer.checkpoint(),
                settlement,
            )
            .await
            .unwrap();
    }
    let page = execution_store
        .read_events(agent_protocol::AgentSessionEventsParams {
            session,
            after_cursor: None,
            limit: agent_protocol::MAX_EXECUTION_PAGE_EVENTS,
        })
        .await
        .unwrap();
    talos_store::test_fixtures::acknowledge(execution_store, &page)
        .await
        .unwrap();
}

#[tokio::test]
async fn generated_sdk_http_routes_match_axum_computer_router() {
    use axum::extract::{MatchedPath, Request as AxumRequest};
    use std::collections::BTreeSet;

    fn normalize_route_segments(path: &str) -> Vec<String> {
        path.trim_start_matches('/')
            .split('/')
            .map(|segment| {
                if (segment.starts_with('{') && segment.ends_with('}')) || segment.starts_with(':')
                {
                    ":".to_owned()
                } else {
                    segment.to_owned()
                }
            })
            .collect()
    }

    async fn probe_matched_route(request: AxumRequest, next: middleware::Next) -> Response {
        let matched = request
            .extensions()
            .get::<MatchedPath>()
            .map(MatchedPath::as_str)
            .unwrap_or("")
            .to_owned();
        if matched == "/v1/*path" {
            return (
                StatusCode::NOT_FOUND,
                [("x-matched-path", matched)],
                Body::empty(),
            )
                .into_response();
        }
        let mut response = next.run(request).await;
        if let Ok(value) = axum::http::HeaderValue::from_str(&matched) {
            response.headers_mut().insert("x-matched-path", value);
        }
        response
    }

    let app = HttpServer::computer_routes()
        .route_layer(middleware::from_fn(probe_matched_route))
        .with_state(test_state(true).await);

    let missing_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(axum::http::Method::OPTIONS)
                .uri("/v1/nonexistent-parity-check")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(missing_resp.status(), StatusCode::NOT_FOUND);
    assert_eq!(missing_resp.headers()["x-matched-path"], "/v1/*path");
    assert!(!missing_resp
        .headers()
        .contains_key(axum::http::header::ALLOW));

    let models_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(axum::http::Method::OPTIONS)
                .uri("/v1/models")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(models_resp.headers()["x-matched-path"], "/v1/models");
    let models_allow: Vec<&str> = models_resp
        .headers()
        .get(axum::http::header::ALLOW)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .collect();
    assert!(models_allow.contains(&"GET"));
    assert!(!models_allow.contains(&"DELETE"));

    let specs = talos_app_protocol::schema::gateway_http_route_specs();
    assert!(!specs.is_empty());
    let mut seen = BTreeSet::new();
    for spec in specs {
        assert!(
            spec.path.starts_with("/v1/"),
            "unexpected HTTP route prefix for {}: {}",
            spec.wire,
            spec.path
        );
        let normalized_spec = normalize_route_segments(&spec.path);
        assert!(
            seen.insert((spec.verb, normalized_spec.clone())),
            "duplicate generated HTTP route spec ({} {})",
            spec.verb,
            spec.path
        );
        let concrete_path: String = spec
            .path
            .split('/')
            .map(|segment| {
                if segment.starts_with('{') && segment.ends_with('}') {
                    "param-segment"
                } else {
                    segment
                }
            })
            .collect::<Vec<_>>()
            .join("/");
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(axum::http::Method::OPTIONS)
                    .uri(&concrete_path)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let matched = response
            .headers()
            .get("x-matched-path")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert_ne!(
            matched, "/v1/*path",
            "generated SDK route {} ({} {}) fell through to /v1/*path",
            spec.wire, spec.verb, spec.path
        );
        assert_eq!(
            normalize_route_segments(matched),
            normalized_spec,
            "generated SDK route {} ({} {}) matched mismatched Axum route {}",
            spec.wire,
            spec.verb,
            spec.path,
            matched
        );
        let allow = response
            .headers()
            .get(axum::http::header::ALLOW)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let allowed_verbs: Vec<&str> = allow.split(',').map(str::trim).collect();
        assert!(
            allowed_verbs.contains(&spec.verb),
            "generated SDK route {} ({} {}) matched Axum route {} with Allow=[{}]",
            spec.wire,
            spec.verb,
            spec.path,
            matched,
            allow
        );
    }
}
