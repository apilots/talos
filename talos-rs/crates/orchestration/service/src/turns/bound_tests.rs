use crate::test_support::recording_provider::{
    wait_for_stream_requests, RecordingAgentExecution, RecordingProvider,
};
use crate::test_support::{run_test_migrations, test_user_input};
use crate::turns::TurnService;
use crate::{SessionMessageQueueService, TimelineEventService};
use agent_protocol::{
    completed_agent_user_input, AgentContext, AgentRunIntent, AgentRunParams, AgentRunSettlement,
    SessionHistoryCursor,
};
use std::sync::Arc;
use talos_error::ErrorCode;
use talos_storage::SqliteStorage;
use talos_store::project::SqliteProjectStore;
use talos_store::session::SqliteSessionStore;
use talos_types::{AgentProviderKind, ModelRef, ModelSelection, SessionTreeIdentity, TalosConfig};

async fn bound_driver(
    recording: Arc<RecordingAgentExecution>,
) -> (Arc<TurnService>, Arc<SqliteSessionStore>, String) {
    let storage = Arc::new(
        SqliteStorage::new_with_max_connections(":memory:", 1)
            .await
            .unwrap(),
    );
    run_test_migrations(storage.pool()).await;
    let store = Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap());
    let mut config = TalosConfig::default();
    config.llm.provider = "anthropic".into();
    config.llm.model = "model-a".into();
    config.llm.anthropic.models = vec![talos_config::ProviderModelConfig {
        name: "model-a".into(),
        context_window: 32_768,
        ..talos_config::ProviderModelConfig::new("model-a")
    }];
    let queue = SessionMessageQueueService::new(10).unwrap();
    let (capabilities, journal, faults) =
        crate::test_support::runtime::execution_capabilities_with_provider(
            storage.pool().clone(),
            RecordingProvider::new(recording.clone()),
            recording.admission_fault.clone(),
            queue,
            config,
            None,
            None,
            None,
        )
        .await;
    let peer = capabilities.peer_id().unwrap().to_owned();
    let sessions = Arc::new(crate::sessions::SessionService::new(
        store.clone(),
        Arc::new(SqliteProjectStore::new(storage).await.unwrap()),
        None,
        &capabilities,
    ));
    let events = TimelineEventService::new(store.clone()).with_readers(
        store.clone(),
        capabilities.execution_store().cloned(),
        capabilities.environment().cloned(),
    );
    sessions.set_coordinator_id(peer.clone());
    let turns = Arc::new(crate::turns::TurnService::new(
        capabilities,
        Arc::new(events),
        sessions.clone(),
        Arc::new(agent_protocol::KeyedLocks::default()),
    ));
    let automation = Arc::new(crate::automation::SessionAutomationService::new(
        talos_store::SqliteExecutionAutomationStore::new(journal.clone()),
        journal.clone(),
        sessions,
        turns.clone(),
        crate::automation::local_skills(None),
    ));
    let runtime_handle = crate::test_support::automation::AutomationHarness::new(
        turns.clone(),
        automation,
        peer.clone(),
    );
    let runtime: crate::test_support::runtime::TestRuntimeSlot = Default::default();
    let _ = runtime.set(runtime_handle);
    *recording.execution_store.lock().unwrap() = Some(journal);
    *recording.runtime.lock().unwrap() = Arc::downgrade(&runtime);
    let _ = faults._runtime.set(runtime);
    (turns, store, peer)
}

fn bound_context(session_id: &str, model_id: &str) -> AgentContext {
    AgentContext {
        session: agent_protocol::AgentSessionContext {
            session_id: session_id.to_owned(),
            provider_kind: AgentProviderKind::Kernel,
            bound_agent_id: None,
            definition: None,
            workspace: talos_config::EffectiveWorkspace {
                workspace_id: "default".into(),
                user_id: "user-1".into(),
                root: std::path::PathBuf::new(),
            },
        },
        turn_id: String::new(),
        tree_identity: SessionTreeIdentity::Primary,
        project_id: None,
        working_directory: None,
        environment: None,
        history_cursor: None,
        model_selection: ModelSelection::without_reasoning(ModelRef {
            provider: "anthropic".into(),
            id: model_id.into(),
        }),
        model: None,
        permission_mode: None,
    }
}

fn run_params(context: AgentContext, intent: AgentRunIntent) -> AgentRunParams {
    let turn_id = context.turn_id.clone();
    let input = completed_agent_user_input(
        if turn_id.is_empty() {
            "turn-placeholder"
        } else {
            &turn_id
        },
        &format!("msg_{}", uuid::Uuid::new_v4().simple()),
        test_user_input("hello bound"),
        1,
    )
    .unwrap();
    AgentRunParams {
        session_input: None,
        subagent_limit: None,
        command: None,
        automation_origin: None,
        context,
        input,
        intent,
    }
}

fn noop_binder() -> crate::turns::LocalResourceBinder {
    Arc::new(|_| Box::pin(async { Ok(Box::new(()) as Box<dyn Send>) }))
}

#[tokio::test]
async fn start_bound_rejects_mismatched_session_empty_turn_and_non_start_intent() {
    let recording = Arc::new(RecordingAgentExecution::default());
    let (driver, _store, peer) = bound_driver(recording).await;
    let binding = driver
        .core
        .bind_session(bound_context("bound-s1", "model-a"), &peer)
        .unwrap();

    // Mismatched session_id
    let mut wrong_session = bound_context("other-session", "model-a");
    wrong_session.turn_id = "turn-1".into();
    let err = driver
        .start_bound(
            &binding,
            run_params(wrong_session, AgentRunIntent::Start),
            noop_binder(),
            None,
        )
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::InvalidRequest));

    // Empty turn_id
    let empty_turn = bound_context("bound-s1", "model-a");
    let err = driver
        .start_bound(
            &binding,
            run_params(empty_turn, AgentRunIntent::Start),
            noop_binder(),
            None,
        )
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::InvalidRequest));

    // Non-Start intent
    let mut retry_ctx = bound_context("bound-s1", "model-a");
    retry_ctx.turn_id = "turn-2".into();
    let err = driver
        .start_bound(
            &binding,
            run_params(
                retry_ctx,
                AgentRunIntent::Retry {
                    retry_of_message_id: "msg-0".into(),
                },
            ),
            noop_binder(),
            None,
        )
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::InvalidRequest));
}

#[tokio::test]
async fn start_bound_overwrites_caller_context_and_refreshes_history_cursor_from_durable_state() {
    use talos_store::session::SessionStore;

    let recording = Arc::new(RecordingAgentExecution::default());
    let (driver, store, peer) = bound_driver(recording.clone()).await;
    let mut record = crate::test_support::test_session_record("bound-s2");
    record.conf.model_selection = Some(ModelSelection::without_reasoning(ModelRef {
        provider: "anthropic".into(),
        id: "model-a".into(),
    }));
    store.insert_session_record(&record).await.unwrap();
    let binding = driver
        .core
        .bind_session(bound_context("bound-s2", "model-a"), &peer)
        .unwrap();

    // Turn 1 establishes durable history cursor on bound-s2.
    let mut first_ctx = bound_context("bound-s2", "model-a");
    first_ctx.turn_id = "turn-1".into();
    let completion = driver
        .start_bound(
            &binding,
            run_params(first_ctx, AgentRunIntent::Start),
            noop_binder(),
            None,
        )
        .await
        .unwrap();
    let settlement = completion.await.unwrap().unwrap();
    assert!(matches!(settlement, AgentRunSettlement::Finished { .. }));
    let expected_cursor = driver
        .core
        .durable_state(&binding.context().session)
        .await
        .unwrap()
        .history_cursor;
    assert_eq!(expected_cursor.completed_turn_id.as_deref(), Some("turn-1"));
    assert!(expected_cursor.completed_event_sequence > 0);

    // Caller supplies spoofed model_selection, working_directory, and stale history_cursor.
    let mut caller_ctx = bound_context("bound-s2", "spoofed-model");
    caller_ctx.turn_id = "turn-2".into();
    caller_ctx.working_directory = Some(std::path::PathBuf::from("/tmp/spoofed"));
    caller_ctx.history_cursor = Some(SessionHistoryCursor::default());
    let completion = driver
        .start_bound(
            &binding,
            run_params(caller_ctx, AgentRunIntent::Start),
            noop_binder(),
            None,
        )
        .await
        .unwrap();
    wait_for_stream_requests(recording.as_ref(), 2).await;
    let settlement = completion.await.unwrap().unwrap();
    assert!(matches!(settlement, AgentRunSettlement::Finished { .. }));

    let requests = recording.stream_requests.lock().unwrap();
    let second_request = &requests[1];
    assert_eq!(second_request.context.turn_id, "turn-2");
    assert_eq!(
        second_request.context.model_selection.model_ref.id,
        "model-a"
    );
    assert_eq!(second_request.context.working_directory, None);
    assert_eq!(second_request.context.history_cursor, Some(expected_cursor));
}
