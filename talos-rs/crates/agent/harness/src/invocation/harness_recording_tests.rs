use super::test_support::{interrupt_params, run_params, FakeMode, FakeProvider};
use super::DefaultAgentHarness;
use agent_protocol::{AgentCommandIdentity, AgentSessionEventsParams};
use std::sync::Arc;
use talos_agent::{
    AgentEventReducer, AgentHarness, AgentHarnessServices, AgentRunExecution, AgentRunSettlement,
    LocalTerminalObserver, AGENT_PROGRESS_EVENT_CAPACITY,
};
use talos_agent_api::{AgentEventPayload, AgentTurnRef};
use talos_error::ErrorCode;
use talos_store::profile::ProfileStore;
use talos_store::SqliteExecutionStore;

async fn fixture(
    mode: FakeMode,
) -> (
    tempfile::TempDir,
    Arc<SqliteExecutionStore>,
    Arc<dyn AgentHarness>,
    FakeProvider,
) {
    let directory = tempfile::tempdir().unwrap();
    let (store, harness, provider) = open_runtime(&directory, mode).await;
    (directory, store, harness, provider)
}

async fn open_runtime(
    directory: &tempfile::TempDir,
    mode: FakeMode,
) -> (
    Arc<SqliteExecutionStore>,
    Arc<dyn AgentHarness>,
    FakeProvider,
) {
    let store = super::test_support::open_journal(directory.path()).await;
    let provider = FakeProvider::new(mode);
    let harness = Arc::new(DefaultAgentHarness::new(
        talos_agent::ProviderInstanceKey::Agent("agent-1".into()),
        provider.clone(),
        store.clone(),
    ));
    (store, harness, provider)
}

async fn settle_without_progress(execution: AgentRunExecution) -> AgentRunSettlement {
    execution.admission.permit.consume().await.unwrap();
    drop(execution.events);
    execution.settlement.recv().await.unwrap()
}

async fn release_and_settle(execution: AgentRunExecution, provider: &FakeProvider) {
    execution.admission.permit.consume().await.unwrap();
    provider.wait_started().await;
    provider.release.notify_one();
    drop(execution.events);
    execution.settlement.recv().await.unwrap();
}

#[tokio::test]
async fn admission_is_durable_before_provider_effects_and_receiver_disconnect_does_not_cancel() {
    let (_directory, store, harness, provider) = fixture(FakeMode::Release).await;
    let params = run_params(AgentTurnRef::new("session-1", "turn-1"), "message-1");
    let scope = params.context.session.clone();
    let execution = harness.start(params).await.unwrap();
    assert!(store.execution_state(&scope).await.unwrap().is_none());
    execution.admission.permit.consume().await.unwrap();
    provider.wait_started().await;
    drop(execution.events);
    drop(execution.settlement);
    provider.release.notify_one();
    let page = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let page = store
                .read_events(AgentSessionEventsParams {
                    session: scope.clone(),
                    after_cursor: None,
                    limit: 256,
                })
                .await
                .unwrap();
            if page
                .events
                .last()
                .is_some_and(|fact| fact.event.payload.is_terminal())
            {
                break page;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(matches!(
        page.events.last().unwrap().event.payload,
        AgentEventPayload::TurnCompleted(_)
    ));
    assert!(page.active_turn.is_none());
}

#[tokio::test]
async fn same_command_replays_local_terminal_but_changed_payload_conflicts() {
    let (_directory, store, harness, provider) = fixture(FakeMode::Release).await;
    let mut params = run_params(AgentTurnRef::new("session-1", "turn-1"), "message-1");
    params.command = Some(AgentCommandIdentity {
        command: talos_types::IdempotentCommand::TurnSubmission,
        idempotency_key: "stable".into(),
        request_id: "request-1".into(),
        request_hash: String::new(),
    });
    release_and_settle(harness.start(params.clone()).await.unwrap(), &provider).await;
    let replay = harness.start(params.clone()).await.unwrap();
    let settlement = settle_without_progress(replay).await;
    assert!(matches!(
        settlement,
        AgentRunSettlement::Finished { result: Ok(()), .. }
    ));
    params.input.created_at += 1;
    assert!(
        matches!(harness.start(params).await, Err(error) if error.is_code(ErrorCode::IdempotencyConflict)),
        "changed input was accepted"
    );
    assert_eq!(
        store
            .terminal_events("session-1", None, 256)
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn cleared_generation_rejects_old_command_and_retired_session_never_reopens() {
    let (_directory, store, harness, provider) = fixture(FakeMode::Release).await;
    let params = run_params(AgentTurnRef::new("session-1", "turn-1"), "message-1");
    let scope = params.context.session.clone();
    release_and_settle(harness.start(params.clone()).await.unwrap(), &provider).await;
    let before = store
        .execution_state(&scope)
        .await
        .unwrap()
        .unwrap()
        .history_cursor;
    let mut stale = before.clone();
    stale.completed_event_sequence += 1;
    assert!(harness
        .clear_session(scope.clone(), stale)
        .await
        .unwrap_err()
        .is_code(ErrorCode::EventCursorExpired));
    let mut foreign = scope.clone();
    foreign.workspace.user_id = "another-user".into();
    assert!(harness
        .clear_session(foreign, before.clone())
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    harness
        .clear_session(scope.clone(), before.clone())
        .await
        .unwrap();
    harness.clear_session(scope.clone(), before).await.unwrap();
    assert_eq!(
        store
            .execution_state(&scope)
            .await
            .unwrap()
            .unwrap()
            .history_cursor
            .history_generation,
        1
    );
    assert!(
        matches!(harness.start(params.clone()).await, Err(error) if error.is_code(ErrorCode::EventCursorExpired)),
        "old generation accepted"
    );
    let current = store
        .execution_state(&scope)
        .await
        .unwrap()
        .unwrap()
        .history_cursor;
    harness
        .retire_session(scope.clone(), current)
        .await
        .unwrap();
    assert!(
        matches!(harness.start(params).await, Err(error) if error.is_code(ErrorCode::SessionNotFound)),
        "retired session accepted"
    );
    assert!(store.is_retired(&scope.session_id).await.unwrap());
}

#[tokio::test]
async fn waiting_interrupt_and_local_memory_usage_settle_at_the_runtime() {
    let (_directory, store, harness, _provider) = fixture(FakeMode::Waiting).await;
    let params = run_params(
        AgentTurnRef::new("session-1", "turn-waiting"),
        "message-waiting",
    );
    let scope = params.context.session.clone();
    let identity = params.context.identity();
    let execution = harness.start(params).await.unwrap();
    assert!(matches!(
        settle_without_progress(execution).await,
        AgentRunSettlement::WaitingForInput { .. }
    ));
    harness
        .interrupt(interrupt_params(identity.clone()))
        .await
        .unwrap();
    let (event, _) = store.settlement(&identity).await.unwrap().unwrap();
    assert!(
        matches!(event.payload,AgentEventPayload::TurnFailed(failed) if failed.error.code==ErrorCode::Cancelled)
    );
    assert!(store
        .execution_state(&scope)
        .await
        .unwrap()
        .unwrap()
        .active_turn
        .is_none());
}

#[tokio::test]
async fn local_memory_observer_usage_is_committed_with_the_original_terminal_fact() {
    let (_directory, store, harness, provider) = fixture(FakeMode::Release).await;
    let observed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let was_observed = observed.clone();
    let journal = store.clone();
    let observer: Arc<LocalTerminalObserver> = Arc::new(move |context, event| {
        let observed = was_observed.clone();
        let journal = journal.clone();
        Box::pin(async move {
            assert!(journal.settlement(&event.identity).await.unwrap().is_none());
            assert!(journal.checkpoint(&event.identity).await.unwrap().is_some());
            observed.store(true, std::sync::atomic::Ordering::SeqCst);
            vec![agent_protocol::AgentMemoryModelUsage {
                request_id: "memory-call-1".into(),
                model_ref: context.model_selection.model_ref,
                usage: talos_types::TokenUsage {
                    input_tokens: 2,
                    output_tokens: 1,
                    total_tokens: 3,
                    ..Default::default()
                },
                completed_at: 1,
                timezone: "UTC".into(),
            }]
        })
    });
    drop(harness);
    let harness = DefaultAgentHarness::new(
        talos_agent::ProviderInstanceKey::Agent("agent-1".into()),
        provider.clone(),
        store.clone(),
    )
    .with_services(AgentHarnessServices {
        terminal_observer: Some(observer),
        ..Default::default()
    });
    let params = run_params(
        AgentTurnRef::new("session-1", "turn-memory"),
        "message-memory",
    );
    let identity = params.context.identity();
    release_and_settle(harness.start(params).await.unwrap(), &provider).await;
    let (_, settlement) = store.settlement(&identity).await.unwrap().unwrap();
    assert!(observed.load(std::sync::atomic::Ordering::SeqCst));
    assert!(
        matches!(settlement,agent_protocol::AgentExecutionSettlement::Finished {memory_usage,..} if memory_usage.len()==1 && memory_usage[0].request_id=="memory-call-1")
    );
}

#[tokio::test]
async fn restarted_runtime_restores_waiting_input_from_its_own_journal() {
    let (directory, store, harness, _) = fixture(FakeMode::Waiting).await;
    let identity = AgentTurnRef::new("session-1", "turn-waiting");
    let params = run_params(identity.clone(), "message-waiting");
    let scope = params.context.session.clone();
    let execution = harness.start(params).await.unwrap();
    let original = settle_without_progress(execution).await;
    let AgentRunSettlement::WaitingForInput { event, .. } = original else {
        panic!("expected waiting Turn");
    };
    let last_sequence = event.sequence;
    drop(harness);
    drop(store);

    let (store, harness, provider) = open_runtime(&directory, FakeMode::Waiting).await;
    let response = super::test_support::response_params(identity.clone(), "answer-1", "action-1");
    let execution = harness.start(response.clone()).await.unwrap();
    assert_eq!(execution.admission.events[0].sequence, last_sequence + 1);
    let resumed = settle_without_progress(execution).await;
    assert!(matches!(
        resumed,
        AgentRunSettlement::WaitingForInput { .. }
    ));
    assert_eq!(
        *provider.continuations.lock().unwrap(),
        vec![Some(talos_agent_api::AgentContinuationRef {
            opaque_id: "continuation-1".into()
        })]
    );

    // The journal keeps the original domain command, including its original cursor.
    let command = agent_protocol::AgentExecutionCommand::Run {
        params: Box::new(response.clone()),
    };
    assert!(store
        .admission(&scope, &identity, &command)
        .await
        .unwrap()
        .is_some());
    let mut replay = harness.start(response.clone()).await.unwrap();
    replay.admission.permit.consume().await.unwrap();
    while replay.events.recv().await.is_some() {}
    replay.settlement.recv().await.unwrap();
    assert_eq!(provider.continuations.lock().unwrap().len(), 1);
    let mut conflicting = response.clone();
    conflicting.input.created_at += 1;
    assert!(
        matches!(harness.start(conflicting).await, Err(error) if error.is_code(ErrorCode::IdempotencyConflict)),
        "changed response was accepted"
    );

    harness
        .interrupt(interrupt_params(identity.clone()))
        .await
        .unwrap();
    let current = store
        .execution_state(&scope)
        .await
        .unwrap()
        .unwrap()
        .history_cursor;
    harness.clear_session(scope, current).await.unwrap();
    assert!(
        matches!(harness.start(response).await, Err(error) if error.is_code(ErrorCode::EventCursorExpired)),
        "stale response was accepted"
    );
}

#[tokio::test]
async fn waiting_runtime_rejects_wrong_action_and_typed_response_before_provider_execution() {
    let (_directory, store, harness, provider) = fixture(FakeMode::Waiting).await;
    let identity = AgentTurnRef::new("session-1", "turn-waiting");
    let execution = harness
        .start(run_params(identity.clone(), "message-waiting"))
        .await
        .unwrap();
    settle_without_progress(execution).await;
    let before = store.checkpoint(&identity).await.unwrap().unwrap();
    let invalid_action =
        super::test_support::response_params(identity.clone(), "answer-1", "other-action");
    assert!(
        matches!(harness.start(invalid_action).await, Err(error) if error.is_code(ErrorCode::Conflict)),
        "wrong action was accepted"
    );
    let mut invalid_response =
        super::test_support::response_params(identity.clone(), "answer-2", "action-1");
    let talos_agent_api::AgentMessageBlockContent::UserContent(
        talos_agent_api::AgentUserContent::UserActionResponse { response, .. },
    ) = &mut invalid_response.input.blocks[0].content
    else {
        unreachable!()
    };
    *response = talos_types::UserActionResponse::SandboxApproval(
        talos_types::SandboxApprovalDecision::AllowOnce,
    );
    assert!(
        matches!(harness.start(invalid_response).await, Err(error) if error.is_code(ErrorCode::InvalidRequest)),
        "mismatched response was accepted"
    );
    assert_eq!(store.checkpoint(&identity).await.unwrap().unwrap(), before);
    assert_eq!(*provider.continuations.lock().unwrap(), vec![None]);
}

#[tokio::test]
async fn failed_waiting_checkpoint_revokes_the_live_action() {
    let (directory, _store, harness, provider) = fixture(FakeMode::LiveWaiting).await;
    let pool = sqlx::SqlitePool::connect_with(
        sqlx::sqlite::SqliteConnectOptions::new()
            .filename(directory.path().join("execution.sqlite")),
    )
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER reject_wait BEFORE UPDATE OF provider_continuation_json ON turn_checkpoints
         WHEN NEW.provider_continuation_json IS NOT NULL
         BEGIN SELECT RAISE(ABORT, 'rejected checkpoint'); END",
    )
    .execute(&pool)
    .await
    .unwrap();
    let identity = AgentTurnRef::new("session-1", "waiting");
    let run = harness
        .start(run_params(identity, "question"))
        .await
        .unwrap();
    run.admission.permit.consume().await.unwrap();
    assert!(run.settlement.recv().await.is_err());
    assert!(provider
        .waiting_cancelled
        .load(std::sync::atomic::Ordering::Acquire));
}

#[tokio::test]
async fn only_a_committed_reply_owns_the_live_action_on_cancellation() {
    let (_directory, store, harness, provider) = fixture(FakeMode::LiveWaiting).await;
    let identity = AgentTurnRef::new("session-1", "approval");
    let run = harness
        .start(run_params(identity.clone(), "question"))
        .await
        .unwrap();
    settle_without_progress(run).await;
    let reply = super::test_support::response_params(identity.clone(), "answer", "action-1");
    let paused = harness.start(reply.clone()).await.unwrap();
    drop(paused.admission);
    paused.settlement.recv().await.unwrap();
    assert!(!provider
        .waiting_cancelled
        .load(std::sync::atomic::Ordering::Acquire));
    let run = harness.start(reply).await.unwrap();
    run.admission.permit.consume().await.unwrap();
    harness
        .interrupt(interrupt_params(identity.clone()))
        .await
        .unwrap();
    assert!(
        matches!(run.settlement.recv().await.unwrap(), AgentRunSettlement::Finished { result: Err(error), .. } if error.is_code(ErrorCode::Cancelled))
    );
    assert!(provider
        .waiting_cancelled
        .load(std::sync::atomic::Ordering::Acquire));
    assert!(matches!(
        store.settlement(&identity).await.unwrap(),
        Some((_, agent_protocol::AgentExecutionSettlement::Finished { .. }))
    ));
}

#[tokio::test]
async fn waiting_runtime_requires_its_local_checkpoint_before_provider_execution() {
    let (directory, _store, harness, provider) = fixture(FakeMode::Waiting).await;
    let identity = AgentTurnRef::new("session-1", "turn-waiting");
    let execution = harness
        .start(run_params(identity.clone(), "message-waiting"))
        .await
        .unwrap();
    settle_without_progress(execution).await;
    let pool = sqlx::SqlitePool::connect_with(
        sqlx::sqlite::SqliteConnectOptions::new()
            .filename(directory.path().join("execution.sqlite")),
    )
    .await
    .unwrap();
    sqlx::query("DELETE FROM turn_checkpoints WHERE session_id = ? AND turn_id = ?")
        .bind(&identity.session_id)
        .bind(&identity.turn_id)
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;

    let response = super::test_support::response_params(identity, "answer-1", "action-1");
    assert!(
        matches!(harness.start(response).await, Err(error) if error.is_code(ErrorCode::Conflict)),
        "missing local checkpoint was accepted"
    );
    assert_eq!(*provider.continuations.lock().unwrap(), vec![None]);
}

#[tokio::test]
async fn recreated_runtime_resolves_private_waiting_state_without_exporting_it() {
    let (directory, store, harness, _) = fixture(FakeMode::Waiting).await;
    let identity = AgentTurnRef::new("session-1", "restart-waiting");
    let params = run_params(identity.clone(), "question");
    let scope = params.context.session.clone();
    let execution = harness.start(params).await.unwrap();
    let settlement = settle_without_progress(execution).await;
    let AgentRunSettlement::WaitingForInput { event: waiting, .. } = settlement else {
        panic!("expected waiting fact")
    };
    harness
        .shutdown(std::time::Duration::from_secs(2))
        .await
        .unwrap();
    drop(harness);
    drop(store);

    let (store, harness, provider) = open_runtime(&directory, FakeMode::Waiting).await;
    let page = store
        .read_events(AgentSessionEventsParams {
            session: scope.clone(),
            after_cursor: None,
            limit: 256,
        })
        .await
        .unwrap();
    assert_eq!(page.events.last().unwrap().event, waiting);
    assert!(!serde_json::to_string(&page)
        .unwrap()
        .contains("continuation-1"));
    let params = super::test_support::response_params(identity.clone(), "answer", "action-1");
    assert!(!serde_json::to_string(&params)
        .unwrap()
        .contains("continuation-1"));
    let execution = harness.start(params).await.unwrap();
    assert!(matches!(
        settle_without_progress(execution).await,
        AgentRunSettlement::WaitingForInput { .. }
    ));
    assert_eq!(
        *provider.continuations.lock().unwrap(),
        vec![Some(talos_agent_api::AgentContinuationRef {
            opaque_id: "continuation-1".into()
        })]
    );
    harness.interrupt(interrupt_params(identity)).await.unwrap();
    harness
        .shutdown(std::time::Duration::from_secs(2))
        .await
        .unwrap();
}

#[tokio::test]
async fn stopped_runtime_rejects_a_paused_permit_without_admitting_or_starting_provider() {
    let (_directory, store, harness, provider) = fixture(FakeMode::Release).await;
    let params = run_params(AgentTurnRef::new("session-1", "paused-stop"), "message-1");
    let scope = params.context.session.clone();
    let execution = harness.start(params).await.unwrap();
    harness
        .stop_execution(std::time::Duration::from_secs(1))
        .await
        .unwrap();
    assert!(execution
        .admission
        .permit
        .consume()
        .await
        .unwrap_err()
        .is_code(ErrorCode::Cancelled));
    assert!(!provider.started.load(std::sync::atomic::Ordering::Acquire));
    assert!(store.execution_state(&scope).await.unwrap().is_none());
    assert_eq!(
        provider
            .shutdown_count
            .load(std::sync::atomic::Ordering::Acquire),
        0
    );
    harness
        .shutdown(std::time::Duration::from_secs(1))
        .await
        .unwrap();
    assert_eq!(
        provider
            .shutdown_count
            .load(std::sync::atomic::Ordering::Acquire),
        1
    );
}

#[tokio::test]
async fn stopping_execution_waits_for_the_local_terminal_journal_commit() {
    let (_directory, store, harness, provider) = fixture(FakeMode::Release).await;
    let params = run_params(AgentTurnRef::new("session-1", "running-stop"), "message-1");
    let scope = params.context.session.clone();
    let execution = harness.start(params).await.unwrap();
    execution.admission.permit.consume().await.unwrap();
    provider.wait_started().await;
    drop(execution.events);
    harness
        .stop_execution(std::time::Duration::from_secs(1))
        .await
        .unwrap();
    let page = store
        .read_events(AgentSessionEventsParams {
            session: scope,
            after_cursor: None,
            limit: 256,
        })
        .await
        .unwrap();
    assert!(page.active_turn.is_none());
    assert!(
        matches!(&page.events.last().unwrap().event.payload, AgentEventPayload::TurnFailed(failure) if failure.error.code == ErrorCode::Cancelled)
    );
    assert!(page.events.last().unwrap().settlement.is_some());
    assert_eq!(
        provider
            .shutdown_count
            .load(std::sync::atomic::Ordering::Acquire),
        0
    );
    harness
        .shutdown(std::time::Duration::from_secs(1))
        .await
        .unwrap();
    assert_eq!(
        provider
            .shutdown_count
            .load(std::sync::atomic::Ordering::Acquire),
        1
    );
}

#[tokio::test]
async fn cancelled_paused_permit_cannot_create_an_unsettled_journal() {
    let (_directory, store, harness, provider) = fixture(FakeMode::Release).await;
    let params = run_params(AgentTurnRef::new("session-1", "paused-cancel"), "message-1");
    let scope = params.context.session.clone();
    let execution = harness.start(params.clone()).await.unwrap();
    harness
        .interrupt(interrupt_params(params.context.identity()))
        .await
        .unwrap();
    execution.settlement.recv().await.unwrap();
    // A newer reservation with the same identity must not revive the old permit.
    let replacement = harness.start(params.clone()).await.unwrap();
    assert!(execution
        .admission
        .permit
        .consume()
        .await
        .unwrap_err()
        .is_code(ErrorCode::Cancelled));
    assert!(store.execution_state(&scope).await.unwrap().is_none());
    assert!(!provider.started.load(std::sync::atomic::Ordering::Acquire));
    replacement.admission.permit.consume().await.unwrap();
    provider.wait_started().await;
    provider.release.notify_one();
    assert!(matches!(
        replacement.settlement.recv().await.unwrap(),
        AgentRunSettlement::Finished { result: Ok(()), .. }
    ));
}

#[tokio::test]
async fn rejected_text_batch_neither_commits_nor_publishes_its_valid_prefix() {
    use talos_agent_api::{
        AgentMessageBlockContent, AgentMessageRole, AgentReasoning, AgentTurnStarted,
    };

    let (_directory, store) = super::test_support::execution_store().await;
    let identity = AgentTurnRef::new("session-1", "reject-batch");
    let params = run_params(identity.clone(), "message-1");
    let (pipeline, sink, mut progress) = talos_agent::AgentEventPipeline::fresh(identity.clone());
    let mut events = vec![pipeline
        .record(AgentEventPayload::TurnStarted(AgentTurnStarted {}))
        .await
        .unwrap()];
    events.extend(
        pipeline
            .record_user_message(params.input.clone())
            .await
            .unwrap(),
    );
    pipeline
        .admit(
            super::event_journal(store.clone()),
            params.context.session.clone(),
            &agent_protocol::AgentExecutionCommand::Run {
                params: Box::new(params),
            },
            events,
        )
        .await
        .unwrap();
    let message = sink.start_message(AgentMessageRole::Agent).await.unwrap();
    let block = sink
        .start_block(
            &message,
            AgentMessageBlockContent::Reasoning(AgentReasoning {
                text: String::new(),
            }),
        )
        .await
        .unwrap();
    let before = pipeline.checkpoint().await;
    while progress.try_recv().is_ok() {}

    let oversized = "x".repeat(agent_protocol::MAX_EXECUTION_EVENT_BYTES);
    let error = sink
        .append_text_deltas(&block, vec!["prefix".into(), oversized])
        .await
        .unwrap_err();
    assert!(error.is_code(ErrorCode::InvalidRequest));
    assert!(progress.try_recv().is_err());
    assert_eq!(pipeline.checkpoint().await, before);
    assert_eq!(store.checkpoint(&identity).await.unwrap().unwrap(), before);
    sink.append_text_deltas(&block, vec!["a".into(), "b".into()])
        .await
        .unwrap();
    assert_eq!(
        progress.try_recv().unwrap().sequence,
        before.last_sequence + 1
    );
    assert_eq!(
        progress.try_recv().unwrap().sequence,
        before.last_sequence + 2
    );
    assert_eq!(
        store.checkpoint(&identity).await.unwrap().unwrap(),
        pipeline.checkpoint().await
    );
}

#[tokio::test]
async fn cancelling_full_progress_buffer_preserves_a_complete_replayable_journal() {
    let (_directory, store, harness, provider) = fixture(FakeMode::BackpressuredProgress).await;
    let params = run_params(AgentTurnRef::new("session-1", "full-cancel"), "message-1");
    let identity = params.context.identity();
    let session = params.context.session.clone();
    let mut execution = harness.start(params.clone()).await.unwrap();
    let admission_len = execution.admission.events.len();
    execution.admission.permit.consume().await.unwrap();
    provider.wait_started().await;
    // The next canonical event has committed while its bounded delivery is blocked.
    let fill = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            if store
                .checkpoint(&identity)
                .await
                .unwrap()
                .unwrap()
                .last_sequence
                > admission_len as u64 + AGENT_PROGRESS_EVENT_CAPACITY as u64
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(
        fill.is_ok(),
        "buffer fill checkpoint: {:?}; settlement: {:?}",
        store.checkpoint(&identity).await.unwrap(),
        store.settlement(&identity).await.unwrap()
    );
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        harness.interrupt(interrupt_params(identity.clone())).await.unwrap();
        assert!(matches!(execution.settlement.recv().await.unwrap(),
            AgentRunSettlement::Finished { result: Err(error), .. } if error.is_code(ErrorCode::Cancelled)));
    }).await.expect("a stalled projection must not block cancellation settlement");
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while execution.events.recv().await.is_some() {}
    })
    .await
    .expect("the cancelled live projection must close");
    let mut replay = harness.start(params).await.unwrap();
    let mut events = replay.admission.events.clone();
    replay.admission.permit.consume().await.unwrap();
    while let Some(event) = replay.events.recv().await {
        events.push(event);
    }
    let AgentRunSettlement::Finished {
        event,
        result: Err(error),
        ..
    } = replay.settlement.recv().await.unwrap()
    else {
        panic!("expected replayed cancellation");
    };
    assert!(error.is_code(ErrorCode::Cancelled));
    events.push(event);
    assert!(events.iter().any(|event| matches!(&event.payload,
        AgentEventPayload::MessageCompleted(message) if message.status == talos_agent_api::AgentMessageStatus::Cancelled)));
    let mut reducer = AgentEventReducer::new(identity.clone());
    for event in events {
        reducer.apply(event).unwrap();
    }
    assert_eq!(
        reducer.checkpoint(),
        store.checkpoint(&identity).await.unwrap().unwrap()
    );
    assert!(store
        .execution_state(&session)
        .await
        .unwrap()
        .unwrap()
        .active_turn
        .is_none());
}

#[tokio::test]
async fn admission_failure_on_new_turn_and_live_input_never_reaches_provider_and_duplicates_replay_once(
) {
    let (directory, store, harness, provider) = fixture(FakeMode::Input).await;
    let pool = sqlx::SqlitePool::connect_with(
        sqlx::sqlite::SqliteConnectOptions::new()
            .filename(directory.path().join("execution.sqlite")),
    )
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER reject_turn_admit BEFORE INSERT ON turn_admissions
         BEGIN SELECT RAISE(ABORT, 'admit-failed'); END",
    )
    .execute(&pool)
    .await
    .unwrap();

    let identity = AgentTurnRef::new("session-1", "turn-admit-fail");
    let mut start = run_params(identity.clone(), "message-1");
    start.command = Some(AgentCommandIdentity {
        command: talos_types::IdempotentCommand::TurnSubmission,
        idempotency_key: "stable-start".into(),
        request_id: "req-start".into(),
        request_hash: String::new(),
    });
    let blocked = harness.start(start.clone()).await.unwrap();
    assert!(blocked.admission.permit.consume().await.is_err());
    assert!(!provider.started.load(std::sync::atomic::Ordering::Acquire));

    sqlx::query("DROP TRIGGER reject_turn_admit")
        .execute(&pool)
        .await
        .unwrap();

    let first = harness.start(start.clone()).await.unwrap();
    first.admission.permit.consume().await.unwrap();
    provider.wait_started().await;
    // Duplicate start command replays without executing Provider twice.
    let duplicate = harness.start(start).await.unwrap();
    duplicate.admission.permit.consume().await.unwrap();

    sqlx::query(
        "CREATE TRIGGER reject_input_admit BEFORE INSERT ON turn_admissions
         BEGIN SELECT RAISE(ABORT, 'input-admit-failed'); END",
    )
    .execute(&pool)
    .await
    .unwrap();
    let mut input = super::test_support::input_params(&identity, "live-1");
    input.command = Some(AgentCommandIdentity {
        command: talos_types::IdempotentCommand::TurnInput,
        idempotency_key: "stable-input".into(),
        request_id: "req-input".into(),
        request_hash: String::new(),
    });
    let blocked_input = harness.submit_input(input.clone()).await.unwrap();
    assert!(blocked_input.permit.consume().await.is_err());
    assert!(!provider
        .input_received
        .load(std::sync::atomic::Ordering::Acquire));
    assert!(matches!(
        first.settlement.recv().await.unwrap(),
        AgentRunSettlement::Finished { result: Err(_), .. }
    ));

    sqlx::query("DROP TRIGGER reject_input_admit")
        .execute(&pool)
        .await
        .unwrap();
    drop(harness);
    drop(store);
    let (store, harness, provider) = open_runtime(&directory, FakeMode::PendingInput).await;
    let ok_id = AgentTurnRef::new("session-1", "turn-input-ok");
    let mut ok_start = run_params(ok_id.clone(), "message-2");
    ok_start.context.history_cursor = Some(
        store
            .execution_state(&ok_start.context.session)
            .await
            .unwrap()
            .unwrap()
            .history_cursor,
    );
    let ok_exec = harness.start(ok_start).await.unwrap();
    ok_exec.admission.permit.consume().await.unwrap();
    provider.wait_started().await;

    let mut ok_input = super::test_support::input_params(&ok_id, "live-1");
    ok_input.command = Some(AgentCommandIdentity {
        command: talos_types::IdempotentCommand::TurnInput,
        idempotency_key: "stable-input".into(),
        request_id: "req-input".into(),
        request_hash: String::new(),
    });
    let first_input = harness.submit_input(ok_input.clone()).await.unwrap();
    first_input.permit.consume().await.unwrap();
    let dup_input = harness.submit_input(ok_input).await.unwrap();
    dup_input.permit.consume().await.unwrap();

    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while !provider
            .input_received
            .load(std::sync::atomic::Ordering::Acquire)
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    harness
        .interrupt(agent_protocol::AgentInterruptParams {
            provider_kind: talos_types::AgentProviderKind::Kernel,
            bound_agent_id: Some("agent-1".into()),
            identity: ok_id.clone(),
        })
        .await
        .unwrap();
    assert!(matches!(
        ok_exec.settlement.recv().await.unwrap(),
        AgentRunSettlement::Finished { .. }
    ));
    let events = store.turn_events(&ok_id).await.unwrap();
    let live_inputs = events
        .iter()
        .filter(|e| {
            matches!(
                &e.payload,
                AgentEventPayload::MessageCompleted(m) if m.message_id == "live-1"
            )
        })
        .count();
    assert_eq!(live_inputs, 1);
    pool.close().await;
}

#[tokio::test]
async fn append_failure_and_restart_between_commit_and_publication_preserve_order_and_usage_once() {
    let (directory, store, harness, provider) = fixture(FakeMode::ProgressThenRelease).await;
    let pool = sqlx::SqlitePool::connect_with(
        sqlx::sqlite::SqliteConnectOptions::new()
            .filename(directory.path().join("execution.sqlite")),
    )
    .await
    .unwrap();
    let observer_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let calls = observer_calls.clone();
    let observer: Arc<LocalTerminalObserver> = Arc::new(move |context, _event| {
        let calls = calls.clone();
        Box::pin(async move {
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            vec![agent_protocol::AgentMemoryModelUsage {
                request_id: "memory-usage-once".into(),
                model_ref: context.model_selection.model_ref,
                usage: talos_types::TokenUsage {
                    input_tokens: 3,
                    output_tokens: 2,
                    total_tokens: 5,
                    ..Default::default()
                },
                completed_at: 1,
                timezone: "UTC".into(),
            }]
        })
    });
    drop(harness);
    let harness = DefaultAgentHarness::new(
        talos_agent::ProviderInstanceKey::Agent("agent-1".into()),
        provider.clone(),
        store.clone(),
    )
    .with_services(AgentHarnessServices {
        terminal_observer: Some(observer.clone()),
        ..Default::default()
    });

    // 1. Append failure on terminal write leaves no stuck reservation after settlement drops.
    sqlx::query(
        "CREATE TRIGGER reject_terminal_append BEFORE INSERT ON execution_events
         WHEN NEW.event_kind = 'turnCompleted'
         BEGIN SELECT RAISE(ABORT, 'append-failed'); END",
    )
    .execute(&pool)
    .await
    .unwrap();
    let failed_id = AgentTurnRef::new("session-1", "turn-append-fail");
    let failed_params = run_params(failed_id.clone(), "message-fail");
    let scope = failed_params.context.session.clone();
    let failed_exec = harness.start(failed_params).await.unwrap();
    failed_exec.admission.permit.consume().await.unwrap();
    provider.wait_started().await;
    drop(failed_exec.events); // simulate slow/cancelled subscriber
    provider.release.notify_one();
    assert!(failed_exec.settlement.recv().await.is_err());

    // 2. Drop trigger and restart runtime; recovery leaves session clean and usage uncommitted.
    sqlx::query("DROP TRIGGER reject_terminal_append")
        .execute(&pool)
        .await
        .unwrap();
    harness
        .shutdown(std::time::Duration::from_secs(2))
        .await
        .unwrap();
    drop(harness);
    drop(store);
    pool.close().await;

    let (store, harness, provider) = open_runtime(&directory, FakeMode::Release).await;
    assert_eq!(observer_calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    let pre_recovery_usage = store.profile_store().usage_summary("user-1").await.unwrap();
    assert_eq!(pre_recovery_usage.usage.total_tokens, 0);
    let state = store.execution_state(&scope).await.unwrap().unwrap();
    assert!(state.active_turn.is_some());
    assert!(store
        .recover_interrupted_turn(&scope, &failed_id, state.history_cursor.history_generation)
        .await
        .unwrap());
    assert!(store
        .execution_state(&scope)
        .await
        .unwrap()
        .unwrap()
        .active_turn
        .is_none());

    // 3. Committed Turn after restart replays in strict sequence order with checkpoint parity & once-only usage.
    drop(harness);
    let harness = DefaultAgentHarness::new(
        talos_agent::ProviderInstanceKey::Agent("agent-1".into()),
        provider.clone(),
        store.clone(),
    )
    .with_services(AgentHarnessServices {
        terminal_observer: Some(observer),
        ..Default::default()
    });
    let ok_id = AgentTurnRef::new("session-1", "turn-after-recover");
    let mut ok_params = run_params(ok_id.clone(), "message-ok");
    ok_params.context.history_cursor = Some(
        store
            .execution_state(&scope)
            .await
            .unwrap()
            .unwrap()
            .history_cursor,
    );
    release_and_settle(harness.start(ok_params).await.unwrap(), &provider).await;
    assert_eq!(observer_calls.load(std::sync::atomic::Ordering::SeqCst), 2);

    let page = store
        .read_events(AgentSessionEventsParams {
            session: scope,
            after_cursor: None,
            limit: 256,
        })
        .await
        .unwrap();
    let ok_events: Vec<_> = page
        .events
        .into_iter()
        .filter(|fact| fact.event.identity == ok_id)
        .map(|fact| fact.event)
        .collect();
    let sequences: Vec<_> = ok_events.iter().map(|e| e.sequence).collect();
    assert_eq!(sequences, (1..=ok_events.len() as u64).collect::<Vec<_>>());
    let mut reducer = AgentEventReducer::new(ok_id.clone());
    for event in ok_events {
        reducer.apply(event).unwrap();
    }
    assert_eq!(
        reducer.checkpoint(),
        store.checkpoint(&ok_id).await.unwrap().unwrap()
    );
    let usage = store.profile_store().usage_summary("user-1").await.unwrap();
    assert_eq!(usage.usage.total_tokens, 5);
}
