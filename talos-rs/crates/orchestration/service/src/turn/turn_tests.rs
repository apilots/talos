use super::*;
use crate::test_support::recording_provider::{
    wait_for_stream_requests, RecordingAgentCoordinator, RecordingAgentExecution, RecordingProvider,
};
use crate::test_support::{canonical_user_admission, run_test_migrations, test_user_input};
use crate::{SessionMessageQueueService, TimelineEventService};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use talos_agent_api::{
    AgentContinuationRef, AgentEvent as CanonicalAgentEvent,
    AgentEventPayload as CanonicalAgentEventPayload, AgentInterruptOutcome, AgentMessage,
    AgentMessageBlock, AgentMessageBlockContent, AgentMessageBlockStarted, AgentMessageBlockStatus,
    AgentMessageRole, AgentMessageStarted, AgentMessageStatus, AgentStopReason, AgentToolCall,
    AgentToolCallArguments, AgentTurnCompleted, AgentTurnFailed, AgentUserContent, AgentUserInput,
};
use talos_coordinator::AgentCoordinator;
use talos_storage::SqliteStorage;
use talos_store::profile::{DatabaseProfileStore, ProfileStore};
use talos_store::project::StorageProjectStore;
use talos_store::session::{
    AgentExecutionStore, CommandReservation, DatabaseSessionStore, IdempotentCommand,
    SessionRecord, SessionStore,
};
use talos_types::talos::{SessionSourceProvider, SessionSourceType, StopReason};
use talos_types::{
    DynamicToolResult, DynamicToolResultParams, ModelRef, ModelSelection, PendingUserAction,
    SandboxApprovalDecision, SandboxApprovalParams, SandboxApprovalPresentation,
    SandboxApprovalReason, SessionConf, StartTurnRequest, TalosConfig, UserActionParams,
    UserActionResponse, UserActionState,
};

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

async fn assert_input_replay(
    service: &TurnService,
    request: talos_agent_api::SubmitTurnInputRequest,
) {
    let first = service
        .submit_turn_input(test_session(), request.clone())
        .await
        .unwrap();
    let replay = service
        .submit_turn_input(test_session(), request)
        .await
        .unwrap();

    assert_eq!(replay, first);
}

async fn start_next_queued(
    service: &TurnService,
) -> talos_error::TalosResult<talos_types::StartTurnResponse> {
    let reply = service
        .queue_command(
            &test_session(),
            agent_protocol::QueueCommand::Start { message_id: None },
        )
        .await?;
    Ok(reply.started.expect("queue admission receipt"))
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
    let store = Arc::new(DatabaseSessionStore::new(storage.clone()).await.unwrap());
    let config = test_config();
    let message_queue =
        SessionMessageQueueService::new(10).expect("queue service should initialize");
    let worker = crate::test_worker::WorkerSlot::default();
    let (coordinator, journal) = crate::test_worker::durable_with_provider_and_fault_and_queue(
        coordinator,
        RecordingProvider::new(agent_execution.clone()),
        agent_execution.admission_fault.clone(),
        message_queue.clone(),
        config.clone(),
        worker.clone(),
    )
    .await;
    let coordinator = crate::test_support::with_worker_environment(
        coordinator,
        Arc::new(
            talos_worker::manager::Manager::new(
                Arc::new(std::sync::RwLock::new(config.clone())),
                Some(std::env::temp_dir()),
            )
            .with_execution_history(journal.clone())
            .with_worktrees(Arc::new(
                talos_worker::workspace::WorkerWorktreeService::new(
                    journal.clone(),
                    config.talos_paths().talos_home.clone(),
                ),
            )),
        ),
    );
    let sessions = Arc::new(crate::session::SessionService::new(
        store.clone(),
        Arc::new(StorageProjectStore::new(storage.clone()).await.unwrap()),
        config.clone(),
        coordinator.clone(),
    ));
    let scope = sessions
        .build_agent_session_context(&test_session())
        .await
        .unwrap();
    coordinator.session_harness(&scope).await.unwrap();
    let mut events = TimelineEventService::new(store.clone());
    events.sessions = Some(sessions.clone());
    sessions.set_coordinator_id(worker.get().unwrap().coordinator_id().to_owned());
    let event_service = Arc::new(events);
    worker
        .get()
        .unwrap()
        .install(Arc::new(queue_dispatch_tests::TestAutomationSkills));
    *agent_execution.worker_store.lock().unwrap() = Some(journal);
    *agent_execution.worker.lock().unwrap() = Arc::downgrade(&worker);
    let service = TurnService::new(
        AgentExecutionDriver::new(coordinator, store.clone(), event_service.clone(), sessions),
        profile_store,
        config,
        Arc::new(agent_protocol::NodeAdmissionGates::default()),
    );
    let timeline = crate::TimelineSubscriptionService::new(event_service)
        .for_session(&service.execution.coordinator, scope);
    (
        service,
        timeline.event_service().clone(),
        store,
        message_queue,
    )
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
    config.llm.model = "test-model".to_string();
    config.llm.anthropic.models = vec![talos_config::ProviderModelConfig {
        name: "Test model".to_string(),
        context_window: 32_768,
        ..talos_config::ProviderModelConfig::new("test-model".to_string())
    }];
    config
}

fn test_session() -> SessionRecord {
    SessionRecord {
        source_type: SessionSourceType::Http,
        source_provider: SessionSourceProvider::Http,
        created_at: 0,
        last_activity: 0,
        conf: SessionConf {
            model_selection: Some(test_model_selection()),
            ..SessionConf::default()
        },
        ..crate::test_support::test_session_record("s1")
    }
}

async fn create_test_session_record(service: &TurnService, store: Arc<DatabaseSessionStore>) {
    let record = test_session();
    service
        .execution
        .sessions
        .save_initial_settings(&record, &record.user_id)
        .await
        .unwrap();
    store
        .insert_session_record(&record)
        .await
        .expect("session record should be created");
}

fn worker_journal(
    execution: &RecordingAgentExecution,
) -> Arc<talos_agent_store::WorkerExecutionStore> {
    execution.worker_store.lock().unwrap().clone().unwrap()
}

async fn wait_for_canonical_terminal(execution: &RecordingAgentExecution) {
    let journal = worker_journal(execution);
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            if journal.active_turn_state("s1").await.unwrap().is_none() {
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
    let worker = execution.worker.lock().unwrap().upgrade().unwrap();
    crate::test_worker::seed_worker_events(
        (service.execution.coordinator.as_ref(), &worker),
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
        agent_protocol::AgentEventReducer::from_checkpoint(identity.clone(), checkpoint).unwrap();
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
                missing_registration: None,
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
async fn provider_default_without_model_id_settles_the_turn() {
    let execution = Arc::new(RecordingAgentExecution::default());
    let (service, _, store, _) = test_service(execution.clone()).await;
    let mut session = test_session();
    session.conf.model_selection = Some(ModelSelection {
        model_ref: ModelRef {
            provider: "external".into(),
            id: String::new(),
        },
        reasoning_effort: None,
        agent_options: Some(Default::default()),
    });
    service
        .execution
        .sessions
        .save_initial_settings(&session, &session.user_id)
        .await
        .unwrap();
    store.insert_session_record(&session).await.unwrap();
    let request = crate::test_support::start_turn_request(&session.id, "hello");
    let accepted = submit_test_start(&service, session, request, None)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), service.drain_execution_delivery())
        .await
        .unwrap();
    let identity = talos_agent_api::AgentTurnRef::new("s1", &accepted.turn_id);
    let events = worker_journal(&execution)
        .turn_events(&identity)
        .await
        .unwrap();
    let terminal = events.last().unwrap();
    assert_eq!(terminal.identity, identity);
    assert!(terminal.payload.is_terminal());
    assert!(store
        .pending_worker_settlements("s1")
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn delivery_drain_joins_inflight_provider_through_business_completion() {
    let execution = Arc::new(RecordingAgentExecution::default());
    execution.hold_provider.store(true, Ordering::SeqCst);
    let (service, _timeline, store, _queue) = test_service(execution.clone()).await;
    create_test_session_record(&service, store.clone()).await;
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
    assert!(worker_journal(&execution)
        .active_turn_state("s1")
        .await
        .unwrap()
        .is_none());
    assert!(store
        .pending_worker_settlements("s1")
        .await
        .unwrap()
        .is_empty());
    let history = worker_journal(&execution)
        .turn_events(&talos_agent_api::AgentTurnRef::new("s1", &accepted.turn_id))
        .await
        .unwrap();
    assert_eq!(
        history
            .iter()
            .filter(|record| record.payload.is_terminal())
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
