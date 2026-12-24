use super::*;
use crate::access::CreateSessionRequest;
use crate::test_support::{run_test_migrations, start_turn_request};
use agent_protocol::{AgentContext, AgentSessionContext};
use async_trait::async_trait;
use bytes::Bytes;
use futures_util::stream;
use opendal::{services::Memory, Operator};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use talos_agent_api::{
    AgentContextCompaction, AgentContextCompactionDelta, AgentEvent as CanonicalAgentEvent,
    AgentEventPayload as CanonicalAgentEventPayload, AgentMessageBlockContent,
    AgentMessageBlockDeltaContent, AgentMessageBlockStatus, AgentMessageRole, AgentMessageStatus,
    AgentRunMetrics, AgentTurnCompleted, AgentTurnRef,
};
use talos_auth::{AuthService, RequestIdentity, UserDto, UserService};
use talos_error::{TalosError, TalosResult};
use talos_storage::SqliteStorage;
use talos_store::file::SqliteFileStore;
use talos_store::project::SqliteProjectStore;
use talos_store::session::{SessionStore, SqliteSessionStore};
use talos_types::talos::{
    ContextCompactionOutcome, ContextCompactionStage, ContextCompactionTrigger, SessionSource,
    TokenUsage,
};

#[derive(Clone)]
pub(super) enum TestAgentExecutionMode {
    Accepted,
    LostAcceptedConfirmation,
    AdmissionBlocked {
        reached: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
    },
    ExecutionFailed,
    Compaction {
        usage: TokenUsage,
        error: Option<TalosError>,
    },
    ExecutionStateBlocked,
    ExecutionStateUnavailable,
    ExecutionStateActive,
    ExecutionClearBlocked,
    ClearFailsOnSecondCall(Arc<std::sync::atomic::AtomicUsize>),
}

#[path = "agent_catalog_tests.rs"]
mod agent_catalog_tests;

#[path = "session_compatibility_tests.rs"]
mod compatibility_tests;

#[path = "first_turn_rollback_tests.rs"]
mod first_turn_rollback_tests;
#[path = "project_lifecycle_tests.rs"]
mod project_lifecycle_tests;
#[path = "session_patch_tests.rs"]
mod session_patch_tests;
#[path = "turn_interrupt_tests.rs"]
mod turn_interrupt_tests;

#[path = "admission_recovery_tests.rs"]
mod admission_recovery_tests;
#[path = "session_send_tests.rs"]
mod session_send_tests;
#[path = "session_title_tests.rs"]
mod session_title_tests;

#[path = "compaction_tests.rs"]
mod compaction_tests;
#[path = "interrupt_queue_tests.rs"]
mod interrupt_queue_tests;
#[path = "maintenance_tests.rs"]
mod maintenance_tests;
#[path = "ownership_boundary_tests.rs"]
mod ownership_boundary_tests;

#[derive(Clone)]
pub(super) struct TestAgentExecution {
    pub(super) mode: TestAgentExecutionMode,
}

impl TestAgentExecution {
    pub(super) fn fixture(mode: TestAgentExecutionMode) -> Arc<Self> {
        Arc::new(Self { mode })
    }
}

static TEST_AGENT_CAPABILITIES: std::sync::LazyLock<agent_protocol::AgentCapabilities> =
    std::sync::LazyLock::new(|| agent_protocol::AgentCapabilities {
        rich_input: vec![
            agent_protocol::AgentUserContentKind::File,
            agent_protocol::AgentUserContentKind::SkillSelection,
        ],
        dynamic_input: true,
        user_actions: Vec::new(),
        durable_continuation: true,
        context_compaction: true,
        native_sessions: false,
    });

pub(super) struct TestAgentSession {
    execution: TestAgentExecution,
}

impl talos_agent::AgentProvider for TestAgentExecution {
    type Session = TestAgentSession;

    fn capabilities(&self) -> &agent_protocol::AgentCapabilities {
        &TEST_AGENT_CAPABILITIES
    }

    async fn session(
        &self,
        _context: AgentSessionContext,
        _control: talos_agent::AgentOperationControl,
    ) -> TalosResult<Self::Session> {
        Ok(TestAgentSession {
            execution: self.clone(),
        })
    }

    async fn shutdown(&self, _control: talos_agent::AgentOperationControl) -> TalosResult<()> {
        Ok(())
    }
}

impl talos_agent::AgentSession for TestAgentSession {
    async fn turn(
        &self,
        mut turn: talos_agent::SessionTurnParams,
    ) -> TalosResult<talos_agent::SessionTurnResult> {
        if let TestAgentExecutionMode::AdmissionBlocked { reached, release } = &self.execution.mode
        {
            reached.notify_one();
            release.notified().await;
        }
        if matches!(self.execution.mode, TestAgentExecutionMode::ExecutionFailed) {
            return Err(TalosError::internal("injected Agent execution failure"));
        }
        let cancellation = turn.control.cancellation();
        loop {
            tokio::select! {
                _ = cancellation.requested() => return Ok(talos_agent::SessionTurnResult::Completed { stop_reason: talos_agent_api::AgentStopReason::EndTurn }),
                delivery = turn.input.receive() => match delivery {
                    Some(delivery) => delivery.accept(),
                    None => return std::future::pending().await,
                }
            }
        }
    }

    async fn compact(
        &self,
        params: talos_agent::SessionCompactionParams,
    ) -> TalosResult<talos_agent::SessionCompactionResult> {
        if let TestAgentExecutionMode::AdmissionBlocked { reached, release } = &self.execution.mode
        {
            reached.notify_one();
            release.notified().await;
        }
        let message = params
            .events
            .start_message(AgentMessageRole::System)
            .await?;
        let block = params
            .events
            .start_block(
                &message,
                AgentMessageBlockContent::ContextCompaction(AgentContextCompaction {
                    trigger: ContextCompactionTrigger::UserRequested,
                    stage: ContextCompactionStage::Preparing,
                    outcome: None,
                    metrics: None,
                    message: None,
                }),
            )
            .await?;
        params
            .events
            .append_block_delta(
                &block,
                AgentMessageBlockDeltaContent::ContextCompaction(AgentContextCompactionDelta {
                    stage: Some(ContextCompactionStage::Completed),
                    outcome: Some(ContextCompactionOutcome::Applied),
                    metrics: Some(Default::default()),
                    message: Some("Context compacted".to_string()),
                }),
            )
            .await?;
        params
            .events
            .complete_block(&block, AgentMessageBlockStatus::Completed)
            .await?;
        params
            .events
            .complete_message(&message, AgentMessageStatus::Completed)
            .await?;
        match &self.execution.mode {
            TestAgentExecutionMode::Compaction { usage, error } => {
                if let Some(error) = error {
                    return Err(error.clone());
                }
                Ok(talos_agent::SessionCompactionResult {
                    usage: usage.clone(),
                })
            }
            _ => Ok(talos_agent::SessionCompactionResult {
                usage: TokenUsage::default(),
            }),
        }
    }

    async fn clear(&self, _control: talos_agent::AgentOperationControl) -> TalosResult<()> {
        match &self.execution.mode {
            TestAgentExecutionMode::ExecutionClearBlocked => std::future::pending().await,
            TestAgentExecutionMode::ClearFailsOnSecondCall(calls)
                if calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1 =>
            {
                Err(TalosError::new(
                    talos_error::ErrorCode::ServiceUnavailable,
                    "injected Provider clear failure",
                ))
            }
            _ => Ok(()),
        }
    }

    async fn close(&self, _control: talos_agent::AgentOperationControl) -> TalosResult<()> {
        Ok(())
    }
}

impl TalosService {
    async fn create_http_session(
        &self,
        actor: &Actor,
        session_id: &str,
    ) -> ServiceResult<SessionInfo> {
        self.create_session(
            actor,
            create_session_params(session_id, request_source(), None),
        )
        .await
    }

    async fn create_session(
        &self,
        actor: &Actor,
        params: CreateSessionRequest,
    ) -> ServiceResult<SessionInfo> {
        let record = self.access.create_session(actor, params).await?;
        self.sessions.session_info(&record).await
    }
}

struct TestAuthService;

pub(super) fn configured_test_config() -> TalosConfig {
    let mut config = TalosConfig::default();
    config.llm.anthropic.models = vec![talos_config::ProviderModelConfig {
        name: "Default test model".to_string(),
        context_window: 32_768,
        ..talos_config::ProviderModelConfig::new(config.llm.model.clone())
    }];
    config
}

fn configured_test_config_with_turn_model() -> TalosConfig {
    let mut config = configured_test_config();
    config
        .llm
        .anthropic
        .models
        .push(talos_config::ProviderModelConfig {
            name: "Turn Model".to_string(),
            context_window: 128_000,
            reasoning: true,
            reasoning_effort: talos_config::ReasoningEffort::Medium,
            speed: talos_config::ModelSpeed::Standard,
            input: vec![talos_config::ModelInputKind::Text],
            ..talos_config::ProviderModelConfig::new("turn-model".to_string())
        });
    config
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

pub(super) async fn test_application(
    agent_execution: Arc<TestAgentExecution>,
    config: TalosConfig,
) -> (TalosService, Arc<SqliteSessionStore>) {
    test_application_with_environment(agent_execution, config, None).await
}

pub(super) async fn test_application_mode(
    mode: TestAgentExecutionMode,
) -> (TalosService, Arc<SqliteSessionStore>) {
    test_application(TestAgentExecution::fixture(mode), configured_test_config()).await
}

async fn test_application_with_environment(
    agent_execution: Arc<TestAgentExecution>,
    config: TalosConfig,
    environment: Option<Arc<dyn agent_protocol::NodeEnvironment>>,
) -> (TalosService, Arc<SqliteSessionStore>) {
    let storage = Arc::new(
        SqliteStorage::new_with_max_connections(":memory:", 1)
            .await
            .unwrap(),
    );
    test_application_with_storage(agent_execution, config, environment, storage).await
}

async fn test_application_with_storage(
    agent_execution: Arc<TestAgentExecution>,
    config: TalosConfig,
    environment: Option<Arc<dyn agent_protocol::NodeEnvironment>>,
    storage: Arc<SqliteStorage>,
) -> (TalosService, Arc<SqliteSessionStore>) {
    let (service, store, _) = test_application_with_execution_storage(
        agent_execution,
        config,
        environment,
        storage,
        None,
    )
    .await;
    (service, store)
}

async fn test_application_with_execution(
    agent_execution: Arc<TestAgentExecution>,
    config: TalosConfig,
) -> (
    TalosService,
    Arc<SqliteSessionStore>,
    Arc<talos_store::SqliteExecutionStore>,
) {
    let storage = Arc::new(
        SqliteStorage::new_with_max_connections(":memory:", 1)
            .await
            .unwrap(),
    );
    test_application_with_execution_storage(agent_execution, config, None, storage, None).await
}

async fn test_application_with_execution_storage(
    agent_execution: Arc<TestAgentExecution>,
    config: TalosConfig,
    environment: Option<Arc<dyn agent_protocol::NodeEnvironment>>,
    storage: Arc<SqliteStorage>,
    delivery_fault: Option<Arc<Mutex<crate::test_runtime::AdmissionFault>>>,
) -> (
    TalosService,
    Arc<SqliteSessionStore>,
    Arc<talos_store::SqliteExecutionStore>,
) {
    run_test_migrations(storage.pool()).await;
    let store = Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap());
    let node_store = Arc::new(talos_store::node::SqliteNodeStore::new(&storage));
    {
        use talos_store::node::NodeStore;
        if node_store
            .get(talos_types::LOCAL_COMPUTER_ID)
            .await
            .unwrap()
            .is_none()
        {
            node_store
                .upsert_local(talos_types::NodeStatus::Enabled, 1)
                .await
                .unwrap();
        }
    }
    let nodes = crate::NodeAccess::local(node_store, Default::default());
    let project_store = Arc::new(SqliteProjectStore::new(storage.clone()).await.unwrap());
    let event_service = Arc::new(TimelineEventService::new(store.clone()));
    let auth = Arc::new(TestAuthService);
    let auth_service: Arc<dyn AuthService> = auth.clone();
    let user_service: Arc<dyn UserService> = auth;
    let lose_confirmation = matches!(
        agent_execution.mode,
        TestAgentExecutionMode::LostAcceptedConfirmation
    );
    let queue =
        crate::SessionMessageQueueService::new(config.agent.message_queue.max_messages_per_session)
            .unwrap();
    let fault_mode = agent_execution.mode.clone();
    let (mut capabilities, journal, base_faults) =
        crate::test_runtime::execution_capabilities_with_provider(
            storage.pool().clone(),
            agent_execution.as_ref().clone(),
            delivery_fault.unwrap_or_else(|| {
                Arc::new(Mutex::new(if lose_confirmation {
                    crate::test_runtime::AdmissionFault::AfterCommit
                } else {
                    crate::test_runtime::AdmissionFault::None
                }))
            }),
            queue.clone(),
            config.clone(),
            environment.clone(),
            None,
            None,
        )
        .await;
    if matches!(
        fault_mode,
        TestAgentExecutionMode::ExecutionStateBlocked
            | TestAgentExecutionMode::ExecutionStateUnavailable
            | TestAgentExecutionMode::ExecutionStateActive
    ) {
        let mut faults = crate::test_runtime::TestExecutionFaults {
            admission_fault: base_faults.admission_fault.clone(),
            queue_delivery: base_faults.queue_delivery.clone(),
            before_gate_release: base_faults.before_gate_release.clone(),
            _directory: base_faults._directory.clone(),
            ..Default::default()
        };
        faults.read_state_fault = Some(Arc::new(move |session: &AgentSessionContext| {
            let mode = fault_mode.clone();
            let session_id = session.session_id.clone();
            Box::pin(async move {
                match mode {
                    TestAgentExecutionMode::ExecutionStateBlocked => std::future::pending().await,
                    TestAgentExecutionMode::ExecutionStateUnavailable => Err(TalosError::new(
                        talos_error::ErrorCode::ServiceUnavailable,
                        "injected execution transport failure",
                    )),
                    TestAgentExecutionMode::ExecutionStateActive => {
                        Ok(Some(agent_protocol::SessionExecutionState {
                            history_cursor: Default::default(),
                            active_turn: Some(AgentTurnRef::new(session_id, "remote-running")),
                            coordinator_id: Some("remote-peer".into()),
                            handoff_ready: false,
                        }))
                    }
                    _ => unreachable!(),
                }
            })
        }));
        capabilities.test_faults = Some(Arc::new(faults));
    }
    if environment.is_none() {
        let file_operator = Operator::new(Memory::default()).unwrap().finish();
        let files = Arc::new(
            crate::manager::files::FileService::new(
                Arc::new(SqliteFileStore::new(&SqliteStorage::from_pool(
                    talos_store::test_fixtures::pool(&journal).clone(),
                ))),
                BTreeMap::from([("local".to_string(), file_operator)]),
                talos_config::FileStorageConfig::default(),
                std::env::temp_dir().join("talos-test-uploads"),
            )
            .unwrap(),
        );
        files.set_history(journal.clone());
        capabilities.environment = Some(Arc::new(
            crate::manager::Manager::new(
                Arc::new(std::sync::RwLock::new(config.clone())),
                Some(std::env::temp_dir()),
            )
            .with_files(Some(files))
            .with_execution_history(journal.clone())
            .with_worktrees(Arc::new(crate::workspace::WorktreeService::new(
                journal.clone(),
                config.talos_paths().talos_home.clone(),
            ))),
        ));
    }
    let peer_id = capabilities.peer_id.clone().unwrap();
    let mut service = TalosService::with_execution_capabilities(
        nodes,
        store.clone(),
        project_store,
        event_service,
        config,
        auth_service,
        user_service,
        capabilities,
    );
    let runtime_handle = crate::agent::automation::test_support::AutomationHarness::new(
        service.turns().execution.clone(),
        peer_id.clone(),
    );
    let runtime: crate::test_runtime::TestRuntimeSlot = Default::default();
    let _ = runtime.set(runtime_handle);
    service.set_coordinator_id(peer_id);
    service.message_queue = queue;
    service.test_runtime = runtime;
    (service, store, journal)
}

fn request_source() -> SessionSource {
    SessionSource::http()
}

#[tokio::test]
async fn first_turn_persists_selected_permission_mode() {
    let (service, _store) = test_application_mode(TestAgentExecutionMode::Accepted).await;
    let actor = Actor::regular("member-user");
    let mut request = start_turn_request("session-initial-permission", "hello");
    request.user_permission_mode = Some(talos_types::UserPermissionMode::AskForApproval);

    service
        .start_turn(&actor, request_source(), request, None)
        .await
        .expect("first turn should create the session");

    let session = service
        .get_session(&actor, "session-initial-permission")
        .await
        .expect("created session should be readable");
    assert_eq!(
        session.effective_mode,
        Some(talos_types::UserPermissionMode::AskForApproval)
    );
}

fn create_session_params(
    session_id: &str,
    source: SessionSource,
    current_directory: Option<std::path::PathBuf>,
) -> CreateSessionRequest {
    CreateSessionRequest {
        provider_kind: Some(talos_types::AgentProviderKind::Kernel),
        node_id: None,
        session_id: session_id.to_string(),
        source,
        model_selection: None,
        user_permission_mode: None,
        project_id: None,
        current_directory,
    }
}

#[tokio::test]
async fn delete_session_clears_its_message_queue() {
    let (service, _store) = test_application_mode(TestAgentExecutionMode::ExecutionFailed).await;
    let actor = Actor::regular("member-user");
    service
        .create_http_session(&actor, "session-delete-queue")
        .await
        .expect("session should be created");
    service
        .message_queue
        .add(
            "session-delete-queue",
            crate::test_support::test_user_input("waiting"),
        )
        .expect("queued message should be added");

    let ack = service
        .delete_session(&actor, "session-delete-queue")
        .await
        .expect("session should be deleted");

    assert!(ack);
    assert_eq!(
        service
            .message_queue
            .list("session-delete-queue")
            .expect("deleted session queue should list")
            .messages,
        Vec::new()
    );
}

#[tokio::test]
async fn existing_session_start_turn_applies_model_selection_before_dispatch() {
    let (service, _store) = test_application(
        TestAgentExecution::fixture(TestAgentExecutionMode::ExecutionFailed),
        configured_test_config_with_turn_model(),
    )
    .await;
    let actor = Actor::regular("member-user");
    service
        .create_http_session(&actor, "session-model-ref")
        .await
        .expect("session should be created");

    let mut request = start_turn_request("session-model-ref", "hello");
    request.model_selection = Some(talos_types::ModelSelection::without_reasoning(
        talos_types::ModelRef {
            provider: "anthropic".to_string(),
            id: "turn-model".to_string(),
        },
    ));
    let _ = service
        .start_turn(&actor, request_source(), request, None)
        .await;

    let session = service
        .get_session(&actor, "session-model-ref")
        .await
        .expect("session should still be readable");
    assert_eq!(session.model_selection.model_ref.provider, "anthropic");
    assert_eq!(session.model_selection.model_ref.id, "turn-model");
}

#[tokio::test]
async fn start_replay_returns_before_reapplying_session_metadata() {
    let (service, _store) = test_application(
        TestAgentExecution::fixture(TestAgentExecutionMode::Accepted),
        configured_test_config_with_turn_model(),
    )
    .await;
    let actor = Actor::regular("member-user");
    service
        .create_http_session(&actor, "session-start-replay")
        .await
        .unwrap();
    let mut request = start_turn_request("session-start-replay", "hello");
    request.model_selection = Some(talos_types::ModelSelection::without_reasoning(
        talos_types::ModelRef {
            provider: "anthropic".to_string(),
            id: "turn-model".to_string(),
        },
    ));

    let first = service
        .start_turn(
            &actor,
            request_source(),
            request.clone(),
            Some("start-replay-key".to_string()),
        )
        .await
        .unwrap();
    let replay = service
        .start_turn(
            &actor,
            request_source(),
            request,
            Some("start-replay-key".to_string()),
        )
        .await
        .unwrap();

    assert_eq!(replay, first);
}

#[tokio::test]
async fn start_key_rejects_different_metadata_before_session_patch() {
    let (service, _store) = test_application(
        TestAgentExecution::fixture(TestAgentExecutionMode::Accepted),
        configured_test_config_with_turn_model(),
    )
    .await;
    let actor = Actor::regular("member-user");
    service
        .create_http_session(&actor, "session-start-conflict")
        .await
        .unwrap();
    let request = start_turn_request("session-start-conflict", "hello");
    service
        .start_turn(
            &actor,
            request_source(),
            request.clone(),
            Some("start-conflict-key".to_string()),
        )
        .await
        .unwrap();
    let mut conflicting = request;
    conflicting.model_selection = Some(talos_types::ModelSelection::without_reasoning(
        talos_types::ModelRef {
            provider: "anthropic".to_string(),
            id: "turn-model".to_string(),
        },
    ));

    let error = service
        .start_turn(
            &actor,
            request_source(),
            conflicting,
            Some("start-conflict-key".to_string()),
        )
        .await
        .expect_err("same key with different metadata must conflict");

    assert!(error.is_code(talos_error::ErrorCode::IdempotencyConflict));
}

#[tokio::test]
async fn existing_session_start_turn_does_not_change_permission_mode() {
    let (service, _store) = test_application_mode(TestAgentExecutionMode::ExecutionFailed).await;
    let actor = Actor::regular("member-user");
    service
        .create_http_session(&actor, "session-existing-permission")
        .await
        .expect("session should be created");

    let mut request = start_turn_request("session-existing-permission", "hello");
    request.user_permission_mode = Some(talos_types::UserPermissionMode::AskForApproval);
    let _ = service
        .start_turn(&actor, request_source(), request, None)
        .await;

    let session = service
        .get_session(&actor, "session-existing-permission")
        .await
        .expect("session should remain readable");
    assert_eq!(session.effective_mode, None);
}

#[tokio::test]
async fn existing_session_start_turn_rejects_a_project_override() {
    let (service, _store) = test_application_mode(TestAgentExecutionMode::ExecutionFailed).await;
    let actor = Actor::regular("member-user");
    let first_directory = tempfile::tempdir().unwrap();
    let second_directory = tempfile::tempdir().unwrap();
    let first_project = service
        .create_project(
            &actor,
            talos_types::ProjectCreateRequest {
                node_id: None,
                name: "First Project".to_string(),
                directory: first_directory.path().to_path_buf(),
            },
        )
        .await
        .unwrap();
    let second_project = service
        .create_project(
            &actor,
            talos_types::ProjectCreateRequest {
                node_id: None,
                name: "Second Project".to_string(),
                directory: second_directory.path().to_path_buf(),
            },
        )
        .await
        .unwrap();
    let mut params = create_session_params("session-project-binding", request_source(), None);
    params.project_id = Some(first_project.project_id.clone());
    service
        .create_session(&actor, params)
        .await
        .expect("project session should be created");

    let mut request = start_turn_request("session-project-binding", "hello");
    request.project_id = Some(second_project.project_id);
    let error = service
        .start_turn(&actor, request_source(), request, None)
        .await
        .unwrap_err();

    assert!(error.is_code(talos_error::ErrorCode::InvalidRequest));
    assert_eq!(
        service
            .get_session(&actor, "session-project-binding")
            .await
            .unwrap()
            .project_id,
        Some(first_project.project_id)
    );
}

async fn assert_session_absent(store: &SqliteSessionStore, session_id: &str) {
    assert!(store
        .get_session_record(session_id)
        .await
        .expect("session read should succeed")
        .is_none());
}

async fn assert_session_creation_rolled_back(
    service: &TalosService,
    store: &SqliteSessionStore,
    session_id: &str,
) {
    assert_session_absent(store, session_id).await;
    let recovery_error = service
        .events
        .recover_timeline(session_id, None, 32)
        .await
        .expect_err("a missing binding must reject timeline recovery");
    assert!(recovery_error.is_code(talos_error::ErrorCode::EventCursorExpired));
    let active_error = service
        .events
        .event_service()
        .read_active_turn(session_id)
        .await
        .expect_err("a missing binding must reject active turn lookup");
    assert!(active_error.is_code(talos_error::ErrorCode::EventCursorExpired));
}

#[path = "session_deletion_tests.rs"]
mod session_deletion_tests;

#[path = "destruction_settlement_tests.rs"]
mod destruction_settlement_tests;

#[path = "file_preview_tests.rs"]
mod file_preview_tests;
#[path = "git_placement_tests.rs"]
mod git_placement_tests;
#[path = "plugin_preparation_tests.rs"]
mod plugin_preparation_tests;

#[path = "trajectory_tests.rs"]
mod trajectory_tests;

#[path = "../automation/goal_loop/facade_tests.rs"]
mod automation_runtime_tests;

#[path = "mcp_callback_tests.rs"]
mod mcp_callback_tests;

async fn seed_execution_fixture(
    service: &TalosService,
    product: &SqliteSessionStore,
    journal: &talos_store::SqliteExecutionStore,
    events: Vec<talos_agent_api::AgentEvent>,
    continuation: Option<talos_agent_api::AgentContinuationRef>,
) {
    crate::test_runtime::seed_execution_events(
        &service.turns().execution,
        product,
        journal,
        events,
        continuation,
    )
    .await;
}

#[tokio::test]
async fn management_only_mode_serves_catalog_and_rejects_turns_without_journal_or_binding_changes()
{
    let storage = Arc::new(
        SqliteStorage::new_with_max_connections(":memory:", 1)
            .await
            .unwrap(),
    );
    run_test_migrations(storage.pool()).await;
    let store = Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap());
    let node_store = Arc::new(talos_store::node::SqliteNodeStore::new(&storage));
    {
        use talos_store::node::NodeStore;
        node_store
            .upsert_local(talos_types::NodeStatus::Enabled, 1)
            .await
            .unwrap();
    }
    let nodes = crate::NodeAccess::local(node_store, Default::default());
    let project_store = Arc::new(SqliteProjectStore::new(storage.clone()).await.unwrap());
    let event_service = Arc::new(TimelineEventService::new(store.clone()));
    let config = configured_test_config();
    let home = tempfile::tempdir().unwrap();
    let manager = Arc::new(crate::manager::Manager::new(
        Arc::new(std::sync::RwLock::new(config.clone())),
        Some(home.path().to_owned()),
    ));
    let auth = Arc::new(TestAuthService);
    let service = TalosService::with_execution_capabilities(
        nodes,
        store.clone(),
        project_store,
        event_service,
        config,
        auth.clone(),
        auth,
        crate::ExecutionCapabilities::with_environment(manager),
    );
    let actor = Actor::regular("member-user");
    let mut existing = crate::test_support::test_session_record("existing-mgmt-session");
    existing.user_id = actor.user_id.clone();
    existing.conf.model_selection = Some(talos_types::ModelSelection::without_reasoning(
        talos_types::ModelRef {
            provider: "anthropic".into(),
            id: "claude-sonnet-4-5".into(),
        },
    ));
    store.insert_session_record(&existing).await.unwrap();
    let before_existing = store
        .get_session_record(&existing.id)
        .await
        .unwrap()
        .unwrap();

    // Management and catalog endpoints succeed without execution harnesses or journal.
    assert!(!service
        .list_agent_providers(
            &actor,
            crate::GetNodeRequest {
                node_id: talos_types::LOCAL_COMPUTER_ID.into(),
            },
        )
        .await
        .unwrap()
        .data
        .is_empty());
    assert!(service
        .list_projects(&actor, talos_types::ProjectListRequest { node_id: None })
        .await
        .is_ok());
    assert!(service
        .list_sessions(&actor, talos_types::SessionListRequest::default())
        .await
        .is_ok());

    // Turn & execution requests fail with typed ServiceUnavailable and mutate nothing.
    let err = service
        .start_turn(
            &actor,
            request_source(),
            start_turn_request("new-mgmt-turn-session", "hello"),
            None,
        )
        .await
        .unwrap_err();
    assert!(err.is_code(talos_error::ErrorCode::ServiceUnavailable));
    assert!(store
        .get_session_record("new-mgmt-turn-session")
        .await
        .unwrap()
        .is_none());

    let err = service
        .start_turn(
            &actor,
            request_source(),
            start_turn_request(&existing.id, "hello"),
            None,
        )
        .await
        .unwrap_err();
    assert!(err.is_code(talos_error::ErrorCode::ServiceUnavailable));
    assert_eq!(
        store
            .get_session_record(&existing.id)
            .await
            .unwrap()
            .unwrap(),
        before_existing
    );
    assert!(service
        .compact_session(&actor, &existing.id)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ServiceUnavailable));
    assert!(service
        .clear_session(&actor, &existing.id)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ServiceUnavailable));
}
