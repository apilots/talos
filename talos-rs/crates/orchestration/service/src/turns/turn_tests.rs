use super::*;
use crate::test_support::recording_provider::{
    wait_for_stream_requests, RecordingAgentExecution, RecordingProvider,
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
use talos_error::{TalosError, TalosResult};
use talos_storage::SqliteStorage;
use talos_store::profile::ProfileStore;
use talos_store::project::SqliteProjectStore;
use talos_store::session::{SessionRecord, SessionStore, SqliteSessionStore};
use talos_types::talos::{SessionSourceProvider, SessionSourceType, StopReason};
use talos_types::{
    DynamicToolResult, DynamicToolResultParams, ModelRef, ModelSelection, PendingUserAction,
    SandboxApprovalDecision, SandboxApprovalParams, SandboxApprovalPresentation,
    SandboxApprovalReason, SessionConf, StartTurnRequest, StartTurnResponse, TalosConfig,
    UserActionParams, UserActionResponse, UserActionState,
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
#[path = "interrupt_tests.rs"]
mod interrupt_lifecycle_tests;
#[path = "queue_dispatch_tests.rs"]
mod queue_dispatch_tests;
#[path = "retry_tests.rs"]
mod retry_tests;
#[path = "running_input_tests.rs"]
mod running_input_tests;
#[path = "session_gate_contention_tests.rs"]
mod session_gate_contention_tests;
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
    let prepared = service.prepare_start_turn(
        &request,
        session.provider_kind,
        session.bound_agent_id.as_deref(),
        idempotency_key,
    )?;
    if let Some(response) = service
        .replay_start_turn(&session.binding(), &prepared)
        .await?
    {
        return Ok(response);
    }
    service.submit_start_turn(session, request, prepared).await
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
    Arc<SqliteSessionStore>,
    SessionMessageQueueService,
) {
    let storage = Arc::new(
        SqliteStorage::new_with_max_connections(":memory:", 1)
            .await
            .unwrap(),
    );
    test_service_with_storage(agent_execution, storage).await
}

async fn test_service_with_storage(
    agent_execution: Arc<RecordingAgentExecution>,
    storage: Arc<SqliteStorage>,
) -> (
    TurnService,
    Arc<TimelineEventService>,
    Arc<SqliteSessionStore>,
    SessionMessageQueueService,
) {
    run_test_migrations(storage.pool()).await;
    let store = Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap());
    let config = test_config();
    let message_queue =
        SessionMessageQueueService::new(10).expect("queue service should initialize");
    let (capabilities, journal, _faults) =
        crate::test_support::runtime::execution_capabilities_with_provider(
            storage.pool().clone(),
            RecordingProvider::new(agent_execution.clone()),
            agent_execution.admission_fault.clone(),
            message_queue.clone(),
            config.clone(),
            None,
            None,
            None,
        )
        .await;
    let peer = capabilities.peer_id().unwrap().to_owned();
    let sessions = Arc::new(crate::sessions::SessionService::new(
        store.clone(),
        Arc::new(SqliteProjectStore::new(storage.clone()).await.unwrap()),
        None,
        &capabilities,
    ));
    let scope = sessions
        .build_agent_session_context(&test_session().binding())
        .await
        .unwrap();
    let events =
        TimelineEventService::new(store.clone()).with_readers(store.clone(), &capabilities);
    sessions.set_coordinator_id(peer.clone());
    let event_service = Arc::new(events);
    let mut service = TurnService::new(
        capabilities,
        event_service.clone(),
        sessions.clone(),
        Arc::new(agent_protocol::KeyedLocks::default()),
    );
    let shared_turns = Arc::new(service.clone());
    let automation = Arc::new(crate::automation::SessionAutomationService::new(
        talos_store::SqliteExecutionAutomationStore::new(journal.clone()),
        journal.clone(),
        sessions,
        shared_turns.clone(),
        Arc::new(queue_dispatch_tests::TestAutomationSkills),
    ));
    let runtime_handle =
        crate::test_support::automation::AutomationHarness::new(shared_turns, automation, peer);
    let runtime: crate::test_support::runtime::TestRuntimeSlot = Default::default();
    let _ = runtime.set(runtime_handle);
    *agent_execution.execution_store.lock().unwrap() = Some(journal);
    service.test_runtime = runtime;
    let timeline = crate::TimelineSubscriptionService::new(event_service).for_session(scope);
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

async fn create_test_session_record(_service: &TurnService, store: Arc<SqliteSessionStore>) {
    let record = test_session();
    store
        .insert_session_record(&record)
        .await
        .expect("session record should be created");
}

fn execution_journal(
    execution: &RecordingAgentExecution,
) -> Arc<talos_store::SqliteExecutionStore> {
    execution.execution_store.lock().unwrap().clone().unwrap()
}

async fn wait_for_canonical_terminal(execution: &RecordingAgentExecution) {
    let journal = execution_journal(execution);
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

async fn seed_execution_fixture(
    service: &TurnService,
    product: &SqliteSessionStore,
    execution: &RecordingAgentExecution,
    events: Vec<CanonicalAgentEvent>,
) {
    let journal = execution.execution_store.lock().unwrap().clone().unwrap();
    crate::test_support::runtime::seed_execution_events(
        service,
        product,
        journal.as_ref(),
        events,
        Some(AgentContinuationRef {
            opaque_id: "continuation-1".into(),
        }),
    )
    .await;
}

async fn fail_execution_fixture(execution: &RecordingAgentExecution, code: talos_error::ErrorCode) {
    let journal = execution.execution_store.lock().unwrap().clone().unwrap();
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
            error: TalosError::new(code, "Execution failed.").to_api_error(),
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
async fn direct_primary_settles_cancellation_and_retries_incomplete_answers() {
    use talos_agent_api::PrimaryTurnOutcomeKind as Kind;
    use talos_error::ErrorCode;
    let execution = Arc::new(RecordingAgentExecution::default());
    let (service, _, store, _) = test_service(execution.clone()).await;
    let timeline = &service.delivery.event_service;
    let journal = execution_journal(&execution);
    let pool = talos_store::test_fixtures::pool(&journal);
    let mut session = test_session();
    session.session_kind = talos_types::SessionKind::Primary;
    session.bound_agent_id = Some("g1".into());
    sqlx::query("INSERT INTO agents(agent_id,user_id,conversation_session_id) VALUES('g1',?,'s1')")
        .bind(&session.user_id)
        .execute(pool)
        .await
        .unwrap();
    store.insert_session_record(&session).await.unwrap();

    for (turn, code, kind) in [
        ("cancelled", Some(ErrorCode::Cancelled), Kind::Stopped),
        ("failed", Some(ErrorCode::InternalError), Kind::Failed),
        ("empty", None, Kind::Failed),
    ] {
        let identity = talos_agent_api::AgentTurnRef::new("s1", turn);
        let input = completed_agent_user_input(turn, turn, test_user_input("hello"), 1).unwrap();
        let mut events = canonical_user_admission(identity.clone(), input, 1, true);
        events.push(CanonicalAgentEvent {
            identity,
            sequence: events.last().unwrap().sequence + 1,
            occurred_at: 2,
            payload: match code {
                Some(code) => CanonicalAgentEventPayload::TurnFailed(AgentTurnFailed {
                    error: TalosError::new(code, "Terminal error").to_api_error(),
                    retryable: false,
                }),
                None => CanonicalAgentEventPayload::TurnCompleted(AgentTurnCompleted {
                    stop_reason: AgentStopReason::EndTurn,
                }),
            },
        });
        seed_execution_fixture(&service, &store, &execution, events).await;
        let mut fact = timeline
            .pending_settlements("s1")
            .await
            .unwrap()
            .pop()
            .unwrap();
        if fact.completed {
            // Simulate a checkpoint one event behind the terminal delivery.
            fact.sequence += 1;
            let error = service
                .settle_agent_terminal(&session.binding(), &fact)
                .await
                .unwrap_err();
            assert!(error.is_code(ErrorCode::Conflict));
            fact.sequence -= 1;
        }
        service
            .settle_agent_terminal(&session.binding(), &fact)
            .await
            .unwrap();
        let saved: String =
            sqlx::query_scalar("SELECT public_outcome FROM agent_decisions WHERE source_offset=?")
                .bind(fact.cursor.offset)
                .fetch_one(pool)
                .await
                .unwrap();
        let outcome: talos_agent_api::PrimaryTurnOutcomeNotice =
            serde_json::from_str(&saved).unwrap();
        assert_eq!(outcome.kind, kind);
        assert_eq!(outcome.error.is_none(), kind == Kind::Stopped);
    }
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
    store.insert_session_record(&session).await.unwrap();
    let request = crate::test_support::start_turn_request(&session.id, "hello");
    let accepted = submit_test_start(&service, session, request, None)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), service.drain_execution_delivery())
        .await
        .unwrap();
    let identity = talos_agent_api::AgentTurnRef::new("s1", &accepted.turn_id);
    let events = execution_journal(&execution)
        .turn_events(&identity)
        .await
        .unwrap();
    let terminal = events.last().unwrap();
    assert_eq!(terminal.identity, identity);
    assert!(terminal.payload.is_terminal());
    assert!(service
        .delivery
        .event_service
        .pending_settlements("s1")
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
        provider_kind: Some(talos_types::AgentProviderKind::Kernel),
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
    assert!(execution_journal(&execution)
        .active_turn_state("s1")
        .await
        .unwrap()
        .is_none());
    assert!(service
        .delivery
        .event_service
        .pending_settlements("s1")
        .await
        .unwrap()
        .is_empty());
    let history = execution_journal(&execution)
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
    let kernel_hash =
        start_turn_hash(&request, talos_types::AgentProviderKind::Kernel, None).unwrap();
    let designer = start_turn_hash(
        &request,
        talos_types::AgentProviderKind::Kernel,
        Some("designer"),
    )
    .unwrap();
    let reviewer = start_turn_hash(
        &request,
        talos_types::AgentProviderKind::Kernel,
        Some("reviewer"),
    )
    .unwrap();
    assert_ne!(kernel_hash, designer);
    assert_ne!(designer, reviewer);
    request.provider_kind = Some(talos_types::AgentProviderKind::Codex);
    assert_ne!(
        kernel_hash,
        start_turn_hash(&request, talos_types::AgentProviderKind::Codex, None).unwrap()
    );
}

#[tokio::test]
async fn back_to_back_turn_start_succeeds_immediately_after_terminal_event() {
    let execution = Arc::new(RecordingAgentExecution::default());
    *execution.turn_errors_remaining.lock().unwrap() = 1;
    let (service, timeline, store, _queue) = test_service(execution.clone()).await;
    create_test_session_record(&service, store).await;
    let mut live = timeline.subscribe_live_events();

    async fn wait_terminal(
        live: &mut crate::timeline::TimelineEventStream,
        turn_id: &str,
    ) -> CanonicalAgentEventPayload {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let event = live.recv().await.unwrap();
                if let Some(agent) = event.event.agent_event() {
                    if agent.identity.turn_id == turn_id && agent.payload.is_terminal() {
                        return agent.payload.clone();
                    }
                }
            }
        })
        .await
        .expect("terminal event must arrive")
    }

    // 1. Failing turn followed immediately by next start on TurnFailed.
    let first = submit_test_start(
        &service,
        test_session(),
        crate::test_support::start_turn_request("s1", "turn-1"),
        None,
    )
    .await
    .unwrap();
    let payload = wait_terminal(&mut live, &first.turn_id).await;
    assert!(matches!(payload, CanonicalAgentEventPayload::TurnFailed(_)));

    let second = submit_test_start(
        &service,
        test_session(),
        crate::test_support::start_turn_request("s1", "turn-2"),
        None,
    )
    .await
    .expect("immediate TurnStart after TurnFailed must not fail with ActiveTurnRunning");
    let payload = wait_terminal(&mut live, &second.turn_id).await;
    assert!(matches!(
        payload,
        CanonicalAgentEventPayload::TurnCompleted(_)
    ));

    // 2. Completed turn followed immediately by next start on TurnCompleted.
    let third = submit_test_start(
        &service,
        test_session(),
        crate::test_support::start_turn_request("s1", "turn-3"),
        None,
    )
    .await
    .expect("immediate TurnStart after TurnCompleted must not fail with ActiveTurnRunning");
    let payload = wait_terminal(&mut live, &third.turn_id).await;
    assert!(matches!(
        payload,
        CanonicalAgentEventPayload::TurnCompleted(_)
    ));
    service.drain_execution_delivery().await;
}
