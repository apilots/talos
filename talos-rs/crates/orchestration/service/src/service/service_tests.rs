use super::*;
use crate::access::CreateSessionRequest;
use crate::test_support::{run_test_migrations, start_turn_request};
use agent_protocol::{
    AgentAdmission, AgentContext, AgentInputParams, AgentInterruptParams, AgentRunExecution,
    AgentRunParams, AgentSessionContext,
};
use async_trait::async_trait;
use bytes::Bytes;
use futures_util::stream;
use opendal::{services::Memory, Operator};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use talos_agent_api::{
    AgentContextCompaction, AgentContextCompactionDelta, AgentEvent as CanonicalAgentEvent,
    AgentEventPayload as CanonicalAgentEventPayload, AgentInterruptOutcome,
    AgentMessageBlockContent, AgentMessageBlockDeltaContent, AgentMessageBlockStatus,
    AgentMessageRole, AgentMessageStatus, AgentRunMetrics, AgentTurnCompleted, AgentTurnRef,
};
use talos_auth::{AuthService, RequestIdentity, UserDto, UserService};
use talos_coordinator::{AgentCoordinator, AgentSelectionParams};
use talos_error::{TalosError, TalosResult};
use talos_storage::SqliteStorage;
use talos_store::file::DatabaseFileStore;
use talos_store::profile::{DatabaseProfileStore, ProfileStore};
use talos_store::project::StorageProjectStore;
use talos_store::session::{
    AgentExecutionStore, CommandReservation, DatabaseSessionStore, IdempotencyReservation,
    IdempotentCommand, SessionStore,
};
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
    WorkerStateBlocked,
    WorkerStateUnavailable,
    WorkerStateActive,
    WorkerClearBlocked,
    ClearFailsOnSecondCall(Arc<std::sync::atomic::AtomicUsize>),
}

#[path = "personal_agent_catalog_tests.rs"]
mod personal_agent_catalog_tests;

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
            TestAgentExecutionMode::WorkerClearBlocked => std::future::pending().await,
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

struct WorkerStateFaultCoordinator {
    execution: Arc<TestAgentExecution>,
    delegate: Arc<dyn AgentCoordinator>,
}

struct TestAgentCoordinator {}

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

crate::test_support::impl_noop_agent_coordinator!(TestAgentCoordinator {
    async fn resolve_agent(&self, _params: AgentSelectionParams) -> TalosResult<String> {
        Ok("default".to_string())
    }




    async fn interrupt(&self, _params: AgentInterruptParams) -> TalosResult<AgentInterruptOutcome> {
        unreachable!("Harness owns cancellation")
    }

    async fn compact_session(&self, _context: AgentContext) -> TalosResult<AgentRunExecution> {
        unreachable!("execution belongs to the test Provider")
    }
});

crate::test_support::impl_delegate_agent_coordinator!(WorkerStateFaultCoordinator {
    async fn read_session_execution_state(
        &self,
        session: AgentSessionContext,
    ) -> TalosResult<Option<agent_protocol::SessionExecutionState>> {
        match self.execution.mode {
            TestAgentExecutionMode::WorkerStateBlocked => std::future::pending().await,
            TestAgentExecutionMode::WorkerStateUnavailable => Err(TalosError::new(
                talos_error::ErrorCode::ServiceUnavailable,
                "injected Worker transport failure",
            )),
            TestAgentExecutionMode::WorkerStateActive => {
                Ok(Some(agent_protocol::SessionExecutionState {
                    history_cursor: Default::default(),
                    active_turn: Some(AgentTurnRef::new(session.session_id, "remote-running")),
                    coordinator_id: Some("remote-peer".into()),
                    handoff_ready: false,
                }))
            }
            _ => self.delegate.read_session_execution_state(session).await,
        }
    }

    async fn session_harness(
        &self,
        context: &AgentSessionContext,
    ) -> TalosResult<Arc<dyn agent_protocol::AgentHarness>> {
        self.delegate.session_harness(context).await
    }

    async fn read_session_events(
        &self,
        params: agent_protocol::AgentSessionEventsParams,
    ) -> TalosResult<agent_protocol::AgentSessionEventsResult> {
        self.delegate.read_session_events(params).await
    }

    async fn worker_environment(
        &self,
        node_id: &str,
        user_id: &str,
    ) -> TalosResult<Arc<dyn agent_protocol::WorkerEnvironment>> {
        self.delegate.worker_environment(node_id, user_id).await
    }







    async fn retire_session(
        &self,
        params: AgentSessionContext,
        expected: talos_types::SessionHistoryCursor,
    ) -> TalosResult<()> {
        self.delegate.retire_session(params, expected).await
    }
});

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
) -> (TalosService, Arc<DatabaseSessionStore>) {
    test_application_with_coordinator(agent_execution, Arc::new(TestAgentCoordinator {}), config)
        .await
}

pub(super) async fn test_application_mode(
    mode: TestAgentExecutionMode,
) -> (TalosService, Arc<DatabaseSessionStore>) {
    test_application(TestAgentExecution::fixture(mode), configured_test_config()).await
}

async fn test_application_with_coordinator(
    agent_execution: Arc<TestAgentExecution>,
    coordinator: Arc<dyn AgentCoordinator>,
    config: TalosConfig,
) -> (TalosService, Arc<DatabaseSessionStore>) {
    test_application_with_environment(agent_execution, coordinator, config, None).await
}

async fn test_application_with_environment(
    agent_execution: Arc<TestAgentExecution>,
    coordinator: Arc<dyn AgentCoordinator>,
    config: TalosConfig,
    environment: Option<Arc<dyn agent_protocol::WorkerEnvironment>>,
) -> (TalosService, Arc<DatabaseSessionStore>) {
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    test_application_with_storage(agent_execution, coordinator, config, environment, storage).await
}

async fn test_application_with_remote_worker(
    storage: Arc<SqliteStorage>,
) -> (TalosService, Arc<DatabaseSessionStore>) {
    let config = configured_test_config();
    let remote =
        crate::test_support::with_environment(Arc::new(TestAgentCoordinator {}), config.clone())
            .await;
    test_application_with_storage(
        TestAgentExecution::fixture(TestAgentExecutionMode::Accepted),
        remote,
        config,
        None,
        storage,
    )
    .await
}

async fn test_application_with_storage(
    agent_execution: Arc<TestAgentExecution>,
    coordinator: Arc<dyn AgentCoordinator>,
    config: TalosConfig,
    environment: Option<Arc<dyn agent_protocol::WorkerEnvironment>>,
    storage: Arc<SqliteStorage>,
) -> (TalosService, Arc<DatabaseSessionStore>) {
    let (service, store, _) = test_application_with_worker_storage(
        agent_execution,
        coordinator,
        config,
        environment,
        storage,
        None,
    )
    .await;
    (service, store)
}

async fn test_application_with_worker(
    agent_execution: Arc<TestAgentExecution>,
    coordinator: Arc<dyn AgentCoordinator>,
    config: TalosConfig,
) -> (
    TalosService,
    Arc<DatabaseSessionStore>,
    Arc<talos_agent_store::WorkerExecutionStore>,
) {
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    test_application_with_worker_storage(agent_execution, coordinator, config, None, storage, None)
        .await
}

async fn test_application_with_worker_storage(
    agent_execution: Arc<TestAgentExecution>,
    coordinator: Arc<dyn AgentCoordinator>,
    config: TalosConfig,
    environment: Option<Arc<dyn agent_protocol::WorkerEnvironment>>,
    storage: Arc<SqliteStorage>,
    delivery_fault: Option<Arc<Mutex<crate::test_worker::AdmissionFault>>>,
) -> (
    TalosService,
    Arc<DatabaseSessionStore>,
    Arc<talos_agent_store::WorkerExecutionStore>,
) {
    run_test_migrations(storage.pool()).await;
    let profile_store: Arc<dyn ProfileStore> = Arc::new(DatabaseProfileStore::new(&storage));
    let store = Arc::new(DatabaseSessionStore::new(storage.clone()).await.unwrap());
    let file_store = Arc::new(DatabaseFileStore::new(&storage));
    let nodes = crate::AgentNodeService::new(Arc::new(
        talos_store::node::DatabaseAgentNodeStore::new(&storage),
    ));
    let project_store = Arc::new(StorageProjectStore::new(storage).await.unwrap());
    let file_operator = Operator::new(Memory::default()).unwrap().finish();
    let files = Arc::new(
        talos_worker::manager::files::FileService::new(
            file_store,
            project_store.clone(),
            BTreeMap::from([("local".to_string(), file_operator)]),
            talos_config::FileStorageConfig::default(),
            std::env::temp_dir().join("talos-test-uploads"),
        )
        .unwrap(),
    );
    let event_service = Arc::new(TimelineEventService::new(store.clone()));
    let auth = Arc::new(TestAuthService);
    let auth_service: Arc<dyn AuthService> = auth.clone();
    let user_service: Arc<dyn UserService> = auth;
    let lose_confirmation = matches!(
        agent_execution.mode,
        TestAgentExecutionMode::LostAcceptedConfirmation
    );
    let fault_injected_worker = matches!(
        agent_execution.mode,
        TestAgentExecutionMode::WorkerStateBlocked
            | TestAgentExecutionMode::WorkerStateUnavailable
            | TestAgentExecutionMode::WorkerStateActive
            | TestAgentExecutionMode::WorkerClearBlocked
    );
    let default_environment = environment.is_none();
    let coordinator = match environment {
        Some(environment) => crate::test_support::with_worker_environment(coordinator, environment),
        None => coordinator,
    };
    let queue =
        crate::SessionMessageQueueService::new(config.agent.message_queue.max_messages_per_session)
            .unwrap();
    let test_worker: crate::test_worker::WorkerSlot = Default::default();
    let (durable, journal) = crate::test_worker::durable_with_provider_and_fault_and_queue(
        coordinator.clone(),
        agent_execution.as_ref().clone(),
        delivery_fault.unwrap_or_else(|| {
            Arc::new(Mutex::new(if lose_confirmation {
                crate::test_worker::AdmissionFault::AfterCommit
            } else {
                crate::test_worker::AdmissionFault::None
            }))
        }),
        queue.clone(),
        config.clone(),
        test_worker.clone(),
    )
    .await;
    let worker_owner = durable.clone();
    let coordinator: Arc<dyn AgentCoordinator> = if fault_injected_worker {
        Arc::new(WorkerStateFaultCoordinator {
            execution: agent_execution,
            delegate: durable,
        })
    } else {
        durable
    };
    files.set_history(journal.clone());
    let coordinator = if default_environment {
        crate::test_support::with_retained_worker_environment(
            coordinator,
            Arc::new(
                talos_worker::manager::Manager::new(
                    Arc::new(std::sync::RwLock::new(config.clone())),
                    Some(std::env::temp_dir()),
                )
                .with_files(Some(files))
                .with_execution_history(journal.clone())
                .with_worktrees(Arc::new(
                    talos_worker::workspace::WorkerWorktreeService::new(
                        journal.clone(),
                        config.talos_paths().talos_home.clone(),
                    ),
                )),
            ),
            worker_owner,
        )
    } else {
        coordinator
    };
    let service = TalosService::new(
        coordinator,
        nodes,
        store.clone(),
        store.clone(),
        project_store,
        profile_store,
        event_service,
        config,
        auth_service,
        user_service,
    );
    let mut service = service;
    service.message_queue = queue;
    service.test_worker = test_worker;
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
        agent_id: None,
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

async fn assert_session_absent(store: &DatabaseSessionStore, session_id: &str) {
    assert!(store
        .get_session_record(session_id)
        .await
        .expect("session read should succeed")
        .is_none());
}

fn turn_submission_reservation(
    session_id: &str,
    idempotency_key: &str,
    request_hash: &str,
) -> CommandReservation {
    let now = chrono::Utc::now().timestamp_millis();
    CommandReservation {
        session_id: session_id.to_string(),
        command: IdempotentCommand::TurnSubmission,
        idempotency_key: idempotency_key.to_string(),
        request_hash: request_hash.to_string(),
        request_id: "request-test".to_string(),
        turn_id: "turn-test".to_string(),
        message_id: "message-test".to_string(),
        lease_id: "lease-test".to_string(),
        now,
        lease_expires_at: now.saturating_add(30_000),
        record_expires_at: None,
    }
}

async fn assert_session_creation_rolled_back(
    service: &TalosService,
    store: &DatabaseSessionStore,
    session_id: &str,
    idempotency_key: Option<&str>,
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
    if let Some(key) = idempotency_key {
        let reservation = store
            .reserve_command(turn_submission_reservation(
                session_id,
                key,
                "new-request-hash",
            ))
            .await
            .expect("idempotency key should be reusable after rollback");
        assert!(matches!(reservation, IdempotencyReservation::Reserved(_)));
    }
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

async fn seed_worker_fixture(
    service: &TalosService,
    product: &DatabaseSessionStore,
    journal: &talos_agent_store::WorkerExecutionStore,
    events: Vec<talos_agent_api::AgentEvent>,
    continuation: Option<talos_agent_api::AgentContinuationRef>,
) {
    crate::test_worker::seed_worker_events(
        (service.access.coordinator(), &service.test_worker),
        service.sessions.as_ref(),
        product,
        journal,
        events,
        continuation,
    )
    .await;
}
