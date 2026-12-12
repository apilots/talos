use super::*;
use crate::test_support::{canonical_user_admission, run_test_migrations, test_user_input};
use crate::test_support::{ProjectTestWorkerEvents, TestWorkerEvents};
use crate::{SessionMessageQueueService, TimelineEventService};
use async_trait::async_trait;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use talos_agent::{
    AgentAdmission, AgentContext, AgentInputParams, AgentInterruptParams, AgentRunExecution,
    AgentRunParams, AgentSessionContext,
};
use talos_agent_api::{
    AgentContinuationRef, AgentEvent as CanonicalAgentEvent,
    AgentEventPayload as CanonicalAgentEventPayload, AgentInterruptOutcome, AgentMessage,
    AgentMessageBlock, AgentMessageBlockContent, AgentMessageBlockStarted, AgentMessageBlockStatus,
    AgentMessageRole, AgentMessageStarted, AgentMessageStatus, AgentStopReason, AgentToolCall,
    AgentToolCallArguments, AgentToolResult, AgentTurnCompleted, AgentTurnFailed, AgentUserContent,
    AgentUserInput,
};
use talos_coordinator::{AgentCoordinator, AgentSelectionParams};
use talos_storage::SqliteStorage;
use talos_store::profile::{DatabaseProfileStore, ProfileStore};
use talos_store::project::MockProjectStore;
use talos_store::session::{
    AgentExecutionStore, CommandReservation, DatabaseSessionStore, IdempotentCommand,
    SessionRecord, SessionStore, SessionTreeIdentity,
};
use talos_types::talos::{SessionSourceProvider, SessionSourceType, StopReason};
use talos_types::{
    DynamicToolResult, DynamicToolResultParams, ModelRef, ModelSelection, PendingUserAction,
    SandboxApprovalDecision, SandboxApprovalParams, SandboxApprovalPresentation,
    SandboxApprovalReason, SessionConf, StartTurnRequest, TalosConfig, UserActionParams,
    UserActionResponse, UserActionState,
};
use tokio::sync::Notify;

#[test]
fn turn_input_accepts_files_without_text() {
    assert!(validate_user_input(&AgentUserInput {
        content: vec![AgentUserContent::File {
            file_id: "file-1".to_string(),
        }],
    })
    .is_ok());
}

#[path = "idempotency_behavior_tests.rs"]
mod idempotency_behavior_tests;
#[path = "service/interrupt_tests.rs"]
mod interrupt_lifecycle_tests;
#[path = "queue_dispatch_tests.rs"]
mod queue_dispatch_tests;
#[path = "retry_tests.rs"]
mod retry_tests;
#[path = "running_input_tests.rs"]
mod running_input_tests;
#[path = "turn_progress_tests.rs"]
mod turn_progress_tests;
#[path = "user_action_recovery_tests.rs"]
mod user_action_recovery_tests;
#[path = "user_action_turn_tests.rs"]
mod user_action_turn_tests;

#[test]
fn turn_input_rejects_duplicate_file_references() {
    assert!(validate_user_input(&AgentUserInput {
        content: vec![
            AgentUserContent::File {
                file_id: "file-1".to_string(),
            },
            AgentUserContent::File {
                file_id: "file-1".to_string(),
            },
        ],
    })
    .is_err());
}

async fn submit_test_start(
    service: &TurnService,
    session: SessionRecord,
    request: StartTurnRequest,
    idempotency_key: Option<&str>,
) -> TalosResult<StartTurnResponse> {
    match service
        .reserve_start_turn(&request, idempotency_key, std::time::Duration::ZERO)
        .await?
    {
        StartTurnReservation::Ready(prepared) => {
            service.submit_start_turn(session, request, prepared).await
        }
        StartTurnReservation::Completed(response) => Ok(response),
    }
}

struct RecordingAgentExecution {
    rich_input: Vec<agent_protocol::AgentUserContentKind>,
    worker_store: Mutex<Option<Arc<talos_store::execution::WorkerExecutionStore>>>,
    stream_request: Mutex<Option<AgentRunParams>>,
    stream_requests: Mutex<Vec<AgentRunParams>>,
    stream_request_received: Notify,
    input_delivery_error: Mutex<Option<talos_error::TalosError>>,
    provider_error: Mutex<Option<talos_error::TalosError>>,
    admission_fault: Arc<Mutex<crate::test_worker::AdmissionFault>>,
    hold_input_delivery: Mutex<bool>,
    input_delivery_started: Arc<Notify>,
    input_delivery_release: Arc<Notify>,
    input_delivery_completed: Arc<AtomicBool>,
    submitted_inputs: Mutex<Vec<AgentInputParams>>,
    turn_errors_remaining: Mutex<usize>,
    dynamic_turn_id: Mutex<Option<String>>,
    completed_stop_reason: Mutex<Option<StopReason>>,
    hold_running_turn: Mutex<bool>,
    hold_provider: AtomicBool,
    provider_reached: Notify,
    provider_release: Notify,
    finish_turn: Notify,
}

impl Default for RecordingAgentExecution {
    fn default() -> Self {
        Self {
            rich_input: vec![agent_protocol::AgentUserContentKind::File],
            worker_store: Mutex::new(None),
            stream_request: Mutex::new(None),
            stream_requests: Mutex::new(Vec::new()),
            stream_request_received: Notify::new(),
            input_delivery_error: Mutex::new(None),
            provider_error: Mutex::new(None),
            admission_fault: Arc::default(),
            hold_input_delivery: Mutex::new(false),
            input_delivery_started: Arc::new(Notify::new()),
            input_delivery_release: Arc::new(Notify::new()),
            input_delivery_completed: Arc::new(AtomicBool::new(false)),
            submitted_inputs: Mutex::new(Vec::new()),
            turn_errors_remaining: Mutex::new(0),
            dynamic_turn_id: Mutex::new(None),
            completed_stop_reason: Mutex::new(None),
            hold_running_turn: Mutex::new(false),
            hold_provider: AtomicBool::new(false),
            provider_reached: Notify::new(),
            provider_release: Notify::new(),
            finish_turn: Notify::new(),
        }
    }
}

#[path = "recording_provider.rs"]
mod recording_provider;
use recording_provider::RecordingProvider;

struct RecordingAgentCoordinator;

#[async_trait]
impl AgentCoordinator for RecordingAgentCoordinator {
    async fn resolve_agent(&self, _params: AgentSelectionParams) -> TalosResult<String> {
        Ok("default".to_string())
    }

    async fn select_execution_node(
        &self,
        _agent_id: &str,
        _user_id: &str,
        preferred_node_id: Option<&str>,
    ) -> TalosResult<String> {
        Ok(preferred_node_id.unwrap_or("embedded").to_string())
    }

    async fn start(&self, _params: AgentRunParams) -> TalosResult<AgentRunExecution> {
        unreachable!("execution is delegated by the scenario Coordinator")
    }

    async fn submit_input(&self, _params: AgentInputParams) -> TalosResult<AgentAdmission> {
        unreachable!("input is delegated by the scenario Coordinator")
    }

    async fn interrupt(&self, _: AgentInterruptParams) -> TalosResult<AgentInterruptOutcome> {
        unreachable!("execution is owned by the generic Harness")
    }

    async fn compact_session(&self, _params: AgentContext) -> TalosResult<AgentRunExecution> {
        unreachable!("not used in turn service tests")
    }

    async fn clear_session(
        &self,
        _params: AgentSessionContext,
        _expected_history_cursor: talos_types::SessionHistoryCursor,
    ) -> TalosResult<()> {
        Ok(())
    }

    async fn close_session(
        &self,
        _params: AgentSessionContext,
        _expected_history_cursor: talos_types::SessionHistoryCursor,
    ) -> TalosResult<()> {
        Ok(())
    }
}

async fn test_service(
    agent_execution: Arc<RecordingAgentExecution>,
) -> (
    TurnService,
    Arc<TimelineEventService>,
    Arc<DatabaseSessionStore>,
    SessionMessageQueueService,
) {
    test_service_with_coordinator(agent_execution, Arc::new(RecordingAgentCoordinator)).await
}

async fn test_service_with_coordinator(
    agent_execution: Arc<RecordingAgentExecution>,
    coordinator: Arc<dyn AgentCoordinator>,
) -> (
    TurnService,
    Arc<TimelineEventService>,
    Arc<DatabaseSessionStore>,
    SessionMessageQueueService,
) {
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    test_service_with_storage(agent_execution, coordinator, storage).await
}

async fn test_service_with_storage(
    agent_execution: Arc<RecordingAgentExecution>,
    coordinator: Arc<dyn AgentCoordinator>,
    storage: Arc<SqliteStorage>,
) -> (
    TurnService,
    Arc<TimelineEventService>,
    Arc<DatabaseSessionStore>,
    SessionMessageQueueService,
) {
    run_test_migrations(storage.pool()).await;
    let profile_store: Arc<dyn ProfileStore> = Arc::new(DatabaseProfileStore::new(&storage));
    let store = Arc::new(DatabaseSessionStore::new(storage).await.unwrap());
    let event_service = Arc::new(TimelineEventService::new(store.clone()));
    let config = test_config();
    let sessions = Arc::new(
        crate::test_support::session_service(
            store.clone(),
            Arc::new(MockProjectStore::new()),
            config.clone(),
        )
        .await,
    );
    let message_queue =
        SessionMessageQueueService::new(10).expect("queue service should initialize");
    let (coordinator, journal) = crate::test_worker::durable_with_provider_and_fault(
        coordinator,
        RecordingProvider::new(agent_execution.clone()),
        agent_execution.admission_fault.clone(),
    )
    .await;
    *agent_execution.worker_store.lock().unwrap() = Some(journal);
    (
        TurnService::new(
            AgentExecutionDriver::new(coordinator, store.clone(), event_service.clone(), sessions),
            profile_store,
            message_queue.clone(),
            config,
            Arc::new(agent_protocol::NodeAdmissionGates::default()),
        ),
        event_service,
        store,
        message_queue,
    )
}

async fn insert_pending_dynamic_action(store: &DatabaseSessionStore, item_id: Option<&str>) {
    store
        .project_test_events(TestWorkerEvents::new(pending_dynamic_action_events(
            item_id,
        )))
        .await
        .unwrap();
}

fn pending_dynamic_action_events(item_id: Option<&str>) -> Vec<CanonicalAgentEvent> {
    let pending_action = PendingUserAction {
        action_id: "action-1".to_string(),
        call_id: "call-1".to_string(),
        item_id: item_id.map(str::to_string),
        state: UserActionState::Pending,
        params: UserActionParams::DynamicToolResult(DynamicToolResultParams {
            tool_name: "AskUser".to_string(),
        }),
    };
    canonical_pending_action_events(
        pending_action,
        item_id.unwrap_or("tool-original"),
        "AskUser",
    )
}

fn canonical_pending_action_events(
    pending_action: PendingUserAction,
    item_id: &str,
    tool_name: &str,
) -> Vec<CanonicalAgentEvent> {
    let identity = talos_agent_api::AgentTurnRef::new("s1", "turn-original");
    let running_message = completed_agent_user_input(
        "turn-original",
        "msg-original",
        test_user_input("running"),
        1,
    )
    .unwrap();
    let mut events = canonical_user_admission(identity.clone(), running_message, 1, true);
    let assistant_message = AgentMessage {
        message_id: "agent-message-original".to_string(),
        turn_id: identity.turn_id.clone(),
        role: AgentMessageRole::Agent,
        status: AgentMessageStatus::InProgress,
        blocks: Vec::new(),
        created_at: 2,
        completed_at: None,
    };
    events.push(CanonicalAgentEvent {
        identity: identity.clone(),
        sequence: events.last().unwrap().sequence + 1,
        occurred_at: 2,
        payload: CanonicalAgentEventPayload::MessageStarted(AgentMessageStarted {
            message: assistant_message,
        }),
    });
    let tool_block = AgentMessageBlock {
        block_id: item_id.to_string(),
        status: AgentMessageBlockStatus::Running,
        content: AgentMessageBlockContent::ToolCall(AgentToolCall {
            call_id: "call-1".to_string(),
            name: tool_name.to_string(),
            arguments: AgentToolCallArguments::Streaming {
                json_fragment: "{}".to_string(),
            },
            progress: Vec::new(),
        }),
        started_at: 3,
        completed_at: None,
    };
    events.push(CanonicalAgentEvent {
        identity: identity.clone(),
        sequence: events.last().unwrap().sequence + 1,
        occurred_at: 3,
        payload: CanonicalAgentEventPayload::MessageBlockStarted(AgentMessageBlockStarted {
            message_id: "agent-message-original".to_string(),
            block: tool_block,
        }),
    });
    let waiting = CanonicalAgentEvent {
        identity,
        sequence: events
            .last()
            .expect("canonical admission event")
            .sequence
            .saturating_add(1),
        occurred_at: 2,
        payload: CanonicalAgentEventPayload::WaitingForInput(
            talos_agent_api::AgentPendingInput::UserAction {
                action: pending_action,
            },
        ),
    };
    events.push(waiting);
    events
}

fn pending_sandbox_approval_events() -> Vec<CanonicalAgentEvent> {
    let pending_action = PendingUserAction {
        action_id: "action-1".to_string(),
        call_id: "call-1".to_string(),
        item_id: Some("tool-original".to_string()),
        state: UserActionState::Pending,
        params: UserActionParams::SandboxApproval(SandboxApprovalParams {
            tool_name: "Bash".to_string(),
            reason: SandboxApprovalReason::RiskyCommand,
            presentation: SandboxApprovalPresentation::Command {
                command: "rm -rf build".to_string(),
                cwd: "/workspace".to_string(),
                risk_summary: None,
            },
            available_decisions: vec![
                SandboxApprovalDecision::AllowOnce,
                SandboxApprovalDecision::Deny,
                SandboxApprovalDecision::Cancel,
            ],
        }),
    };
    canonical_pending_action_events(pending_action, "tool-original", "Bash")
}

fn test_model_selection() -> ModelSelection {
    ModelSelection::without_reasoning(ModelRef {
        provider: "anthropic".to_string(),
        id: "test-model".to_string(),
    })
}

fn test_config() -> TalosConfig {
    let mut config = TalosConfig::default();
    config.worker.llm.model = "test-model".to_string();
    config.worker.llm.anthropic.models = vec![talos_config::ProviderModelConfig {
        reasoning_replay: Default::default(),
        reasoning_efforts: None,
        request_parameters: Default::default(),
        id: "test-model".to_string(),
        name: "Test model".to_string(),
        context_window: 32_768,
        reasoning: false,
        reasoning_effort: Default::default(),
        speed: Default::default(),
        input: Vec::new(),
        cost: Default::default(),
    }];
    config
}

fn test_session() -> SessionRecord {
    SessionRecord {
        session_kind: talos_types::SessionKind::Standard,
        id: "s1".to_string(),
        agent_id: "default".to_string(),
        execution_node_id: "embedded".to_string(),
        tree_identity: SessionTreeIdentity::Primary,
        workspace_id: "default".to_string(),
        title: "Untitled Session".to_string(),
        user_id: "user-1".to_string(),
        source_type: SessionSourceType::Http,
        source_provider: SessionSourceProvider::Http,
        channel_id: None,
        thread_id: None,
        environment: None,
        created_at: 0,
        last_activity: 0,
        message_count: 0,
        latest_turn_seq: 0,
        memory_processed_until_event_seq: 0,
        usage: Default::default(),
        conf: SessionConf {
            model_selection: Some(test_model_selection()),
            ..SessionConf::default()
        },
        project_id: None,
        current_directory: None,
        pinned: false,
    }
}

async fn create_test_session_record(store: Arc<DatabaseSessionStore>) {
    let record = test_session();
    store
        .insert_session_record(&record)
        .await
        .expect("session record should be created");
}

async fn wait_for_stream_requests(executor: &RecordingAgentExecution, expected: usize) {
    // Synchronize with admission, not polling speed or cold stack symbolization.
    // The timeout is only a deadlock guard for a stalled test fixture.
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if executor.stream_requests.lock().unwrap().len() >= expected {
                return;
            }
            executor.stream_request_received.notified().await;
        }
    })
    .await
    .expect("queued turns should be dispatched");
}

async fn wait_for_canonical_terminal(store: &DatabaseSessionStore) {
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            if store.get_agent_active_turn("s1").await.unwrap().is_none() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("canonical Turn should settle");
}

async fn seed_worker_fixture(
    service: &TurnService,
    product: &DatabaseSessionStore,
    execution: &RecordingAgentExecution,
    events: Vec<CanonicalAgentEvent>,
) {
    let journal = execution.worker_store.lock().unwrap().clone().unwrap();
    crate::test_worker::seed_worker_events(
        service.execution.sessions.as_ref(),
        product,
        journal.as_ref(),
        events,
        Some(AgentContinuationRef {
            opaque_id: "continuation-1".into(),
        }),
    )
    .await;
}

async fn fail_worker_fixture(execution: &RecordingAgentExecution, code: talos_error::ErrorCode) {
    let journal = execution.worker_store.lock().unwrap().clone().unwrap();
    let scope = journal.session_scope("s1").await.unwrap().unwrap();
    let identity = journal
        .execution_state(&scope)
        .await
        .unwrap()
        .unwrap()
        .active_turn
        .unwrap();
    let checkpoint = journal.checkpoint(&identity).await.unwrap().unwrap();
    let mut reducer =
        talos_agent::AgentEventReducer::from_checkpoint(identity.clone(), checkpoint).unwrap();
    let mut events = reducer
        .close_open_lifecycle(
            AgentMessageStatus::Failed,
            AgentMessageBlockStatus::Failed,
            2,
        )
        .unwrap();
    let event = CanonicalAgentEvent {
        identity,
        sequence: reducer.next_sequence(),
        occurred_at: 2,
        payload: CanonicalAgentEventPayload::TurnFailed(AgentTurnFailed {
            error: TalosError::new(code, "Worker execution failed.").to_api_error(),
            retryable: false,
        }),
    };
    reducer.apply(event.clone()).unwrap();
    events.push(event);
    journal
        .append(
            &scope,
            events,
            &reducer.checkpoint(),
            Some(agent_protocol::AgentExecutionSettlement::Finished {
                metrics: reducer.checkpoint().metrics.clone(),
                memory_usage: Vec::new(),
            }),
        )
        .await
        .unwrap();
}

async fn complete_held_turn(service: &TurnService, execution: &RecordingAgentExecution) {
    execution.finish_turn.notify_one();
    tokio::time::timeout(Duration::from_secs(3), service.drain_execution_delivery())
        .await
        .unwrap();
}

#[tokio::test]
async fn delivery_drain_joins_inflight_provider_through_business_completion() {
    let execution = Arc::new(RecordingAgentExecution::default());
    execution.hold_provider.store(true, Ordering::SeqCst);
    let (service, _timeline, store, _queue) = test_service(execution.clone()).await;
    create_test_session_record(store.clone()).await;
    let submit = |input: &str| StartTurnRequest {
        agent_id: None,
        git_placement: None,
        node_id: None,
        session_id: "s1".into(),
        input: test_user_input(input),
        model_selection: None,
        user_permission_mode: None,
        project_id: None,
        current_directory: None,
        client_request_id: Some(input.replace(' ', "-")),
    };
    let request = submit("before shutdown");
    let admitting = service.clone();
    let started =
        tokio::spawn(
            async move { submit_test_start(&admitting, test_session(), request, None).await },
        );
    execution.provider_reached.notified().await;
    let drain = service.drain_execution_delivery();
    tokio::pin!(drain);
    assert!(futures_util::poll!(&mut drain).is_pending());
    execution.provider_release.notify_one();
    let accepted = started.await.unwrap().unwrap();
    tokio::time::timeout(Duration::from_secs(5), drain)
        .await
        .unwrap();
    assert!(store.get_agent_active_turn("s1").await.unwrap().is_none());
    assert!(store
        .pending_worker_settlements("s1")
        .await
        .unwrap()
        .is_empty());
    let history = store
        .list_agent_turn_events(
            &talos_agent_api::AgentTurnRef::new("s1", &accepted.turn_id),
            100,
        )
        .await
        .unwrap();
    assert_eq!(
        history
            .iter()
            .filter(|event| event.payload.is_terminal())
            .count(),
        1
    );
    assert!(
        submit_test_start(&service, test_session(), submit("after shutdown"), None)
            .await
            .unwrap_err()
            .is_code(talos_error::ErrorCode::ServiceUnavailable)
    );
    assert_eq!(execution.stream_requests.lock().unwrap().len(), 1);
}

#[test]
fn selecting_an_agent_preserves_the_main_request_fingerprint() {
    let raw = r#"{"nodeId":"embedded","sessionId":"session-1","input":{"content":[{"type":"text","text":"hello"}]},"gitPlacement":null,"modelSelection":null,"userPermissionMode":null,"projectId":null,"currentDirectory":null,"clientRequestId":"request-1"}"#;
    let mut request: StartTurnRequest = serde_json::from_str(raw).unwrap();
    assert_eq!(
        start_turn_hash(&request).unwrap(),
        "fd95afa4dd42fbdcf9e409d08fc241bc891cb67d826f18d58da2f41a1f6ba640"
    );
    request.agent_id = Some("designer".into());
    let designer = start_turn_hash(&request).unwrap();
    request.agent_id = Some("reviewer".into());
    assert_ne!(designer, start_turn_hash(&request).unwrap());
}
