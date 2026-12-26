use super::test_fixtures::{checkpoint, command, event, history_supplement, session};

use super::*;
use agent_protocol::{AgentExecutionCommand, AgentExecutionSettlement, AgentSessionEventsParams};
use talos_agent_api::{
    AgentEventPayload, AgentMessage, AgentMessageRole, AgentMessageStatus, AgentRunMetrics,
    AgentTurnRef, AgentTurnStarted,
};

async fn admit(store: &SqliteExecutionStore) {
    store
        .admit(
            &session(),
            &command(),
            vec![event(
                1,
                AgentEventPayload::TurnStarted(AgentTurnStarted {}),
            )],
            &checkpoint(1),
        )
        .await
        .unwrap();
}

pub(super) async fn admitted_store() -> (tempfile::TempDir, SqliteExecutionStore) {
    let directory = tempfile::tempdir().unwrap();
    let store = SqliteExecutionStore::open(&directory.path().join("execution.sqlite"))
        .await
        .unwrap();
    admit(&store).await;
    (directory, store)
}

#[tokio::test]
async fn history_identity_must_be_complete_even_before_admission() {
    let (_dir, store) = admitted_store().await;
    let mut absent = session();
    absent.session_id = "absent".into();
    assert_eq!(store.history_generation(&absent).await.unwrap(), None);
    for blank in ["", "  "] {
        let mut no_session = absent.clone();
        no_session.session_id = blank.into();
        let mut no_user = absent.clone();
        no_user.workspace.user_id = blank.into();
        let mut no_workspace = absent.clone();
        no_workspace.workspace.workspace_id = blank.into();
        let mut no_agent = session();
        no_agent.bound_agent_id = Some(blank.into());
        for scope in [no_session, no_user, no_workspace, no_agent] {
            assert!(store
                .history_generation(&scope)
                .await
                .unwrap_err()
                .is_code(ErrorCode::InvalidRequest));
            assert!(store
                .read_history_events(AgentSessionEventsParams {
                    session: scope,
                    after_cursor: None,
                    limit: 1
                })
                .await
                .unwrap_err()
                .is_code(ErrorCode::InvalidRequest));
        }
    }
}

#[tokio::test]
async fn authorized_history_resolves_identity_after_the_reader_acquires_the_session_gate() {
    let (_dir, store) = admitted_store().await;
    let mut ids = session();
    ids.workspace.root = Default::default();
    let gate = store.session_gate("session").unwrap().write_owned().await;
    let query = AgentSessionEventsParams {
        session: ids.clone(),
        after_cursor: None,
        limit: 1,
    };
    let read = store.read_history_events(query.clone());
    tokio::pin!(read);
    tokio::select! { biased; _=&mut read=>panic!("history read bypassed the writer"), _=std::future::ready(())=>{} }
    drop(gate);
    assert_eq!(read.await.unwrap().events.len(), 1);
    assert!(store
        .read_events(query)
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    let mut tx = store.pool.begin().await.unwrap();
    assert!(SqliteExecutionStore::reserve_writer_binding(&mut tx, &ids)
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
}

async fn seal_and_read_capture(
    store: &SqliteExecutionStore,
) -> agent_protocol::AgentSessionEventsResult {
    store
        .append(
            &session(),
            vec![event(
                2,
                AgentEventPayload::TurnFailed(talos_agent_api::AgentTurnFailed {
                    error: TalosError::new(ErrorCode::Cancelled, "Cancelled.").to_api_error(),
                    retryable: false,
                }),
            )],
            &checkpoint(2),
            Some(agent_protocol::AgentExecutionSettlement::Finished {
                missing_registration: None,
                memory_usage: vec![],
                metrics: Default::default(),
            }),
        )
        .await
        .unwrap();
    store
        .read_events(AgentSessionEventsParams {
            session: session(),
            after_cursor: None,
            limit: 256,
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn interrupted_turn_uses_the_execution_binding_for_a_remote_history_request() {
    let (_directory, store) = admitted_store().await;
    let mut request = session();
    request.workspace.root.clear();
    let turn = AgentTurnRef::new("session", "turn");
    assert!(store
        .recover_interrupted_turn(&request, &turn, 0)
        .await
        .unwrap());
    let state = store.execution_state(&session()).await.unwrap().unwrap();
    assert_eq!(
        state.history_cursor.completed_turn_id.as_deref(),
        Some("turn")
    );
}

#[tokio::test]
async fn execution_replays_durable_records_after_restart() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("execution.sqlite");
    let store = SqliteExecutionStore::open(&path).await.unwrap();
    admit(&store).await;
    store.pool.close().await;
    let reopened = SqliteExecutionStore::open(&path).await.unwrap();
    let result = reopened
        .read_events(AgentSessionEventsParams {
            session: session(),
            after_cursor: None,
            limit: 10,
        })
        .await
        .unwrap();
    assert_eq!(result.events.len(), 1);
    assert_eq!(
        result.active_turn,
        Some(AgentTurnRef::new("session", "turn"))
    );
    assert_eq!(
        result.events[0].event,
        event(1, AgentEventPayload::TurnStarted(AgentTurnStarted {}))
    );
}

#[tokio::test]
async fn retiring_an_already_cleared_source_preserves_its_generation_and_fence() {
    let (_directory, store) = admitted_store().await;
    store
        .append(
            &session(),
            vec![event(
                2,
                AgentEventPayload::TurnCompleted(talos_agent_api::AgentTurnCompleted {
                    stop_reason: talos_agent_api::AgentStopReason::EndTurn,
                }),
            )],
            &checkpoint(2),
            Some(AgentExecutionSettlement::Finished {
                missing_registration: None,
                memory_usage: vec![],
                metrics: AgentRunMetrics::default(),
            }),
        )
        .await
        .unwrap();
    store.clear(&session(), 0).await.unwrap();
    store.clear(&session(), 0).await.unwrap();
    store.retire(&session()).await.unwrap();
    store.retire(&session()).await.unwrap();
    let state = store.execution_state(&session()).await.unwrap().unwrap();
    assert_eq!(state.history_cursor.history_generation, 1);
    assert!(store.is_retired(&session().session_id).await.unwrap());
    assert!(store
        .admit(
            &session(),
            &command(),
            vec![event(
                1,
                AgentEventPayload::TurnStarted(AgentTurnStarted {})
            )],
            &checkpoint(1),
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::SessionNotFound));
}

#[tokio::test]
async fn clearing_cannot_reopen_a_retired_source() {
    let directory = tempfile::tempdir().unwrap();
    let store = SqliteExecutionStore::open(&directory.path().join("execution.sqlite"))
        .await
        .unwrap();
    store.retire(&session()).await.unwrap();
    assert!(store
        .clear(&session(), 0)
        .await
        .unwrap_err()
        .is_code(ErrorCode::SessionNotFound));
    assert_eq!(
        store
            .execution_state(&session())
            .await
            .unwrap()
            .unwrap()
            .history_cursor
            .history_generation,
        1
    );
    assert!(store.is_retired(&session().session_id).await.unwrap());
    assert!(store
        .admit(
            &session(),
            &command(),
            vec![event(
                1,
                AgentEventPayload::TurnStarted(AgentTurnStarted {})
            )],
            &checkpoint(1),
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::SessionNotFound));
}

#[tokio::test]
async fn cursor_and_binding_cannot_read_another_user_or_generation() {
    let (_directory, store) = admitted_store().await;
    let mut other = session();
    other.workspace.user_id = "bob".into();
    let failure = store
        .read_events(AgentSessionEventsParams {
            session: other,
            after_cursor: None,
            limit: 1,
        })
        .await
        .unwrap_err();
    assert!(failure.is_code(ErrorCode::PermissionDenied));
    let failure = store
        .read_events(AgentSessionEventsParams {
            session: session(),
            after_cursor: Some(cursor(&session(), 2, 0)),
            limit: 1,
        })
        .await
        .unwrap_err();
    assert!(failure.is_code(ErrorCode::EventCursorExpired));
}

#[tokio::test]
async fn idempotent_input_rejects_changed_payload_without_writing_more_events() {
    let (_directory, store) = admitted_store().await;
    assert!(store
        .admission(
            &session(),
            &AgentTurnRef::new("session", "turn"),
            &command()
        )
        .await
        .unwrap()
        .is_some());
    let mut changed = command();
    if let AgentExecutionCommand::Input { params } = &mut changed {
        params.input.created_at = 2;
    }
    let failure = store
        .admission(&session(), &AgentTurnRef::new("session", "turn"), &changed)
        .await
        .unwrap_err();
    assert!(failure.is_code(ErrorCode::IdempotencyConflict));
    assert_eq!(
        store
            .turn_events(&AgentTurnRef::new("session", "turn"))
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn oversized_fact_rolls_back_and_memory_progress_advances_atomically() {
    let (_directory, store) = admitted_store().await;
    let mut huge = match command() {
        AgentExecutionCommand::Input { params } => params.input,
        _ => unreachable!(),
    };
    huge.message_id = "x".repeat(agent_protocol::MAX_EXECUTION_EVENT_BYTES);
    let failure = store
        .append(
            &session(),
            vec![event(2, AgentEventPayload::MessageCompleted(huge))],
            &checkpoint(2),
            None,
        )
        .await
        .unwrap_err();
    assert!(failure.is_code(ErrorCode::InvalidRequest));
    let page = store
        .read_events(AgentSessionEventsParams {
            session: session(),
            after_cursor: None,
            limit: 256,
        })
        .await
        .unwrap();
    assert_eq!(page.events.len(), 1);
    store
        .advance_memory_progress("session", 0, page.next_cursor.offset as u64)
        .await
        .unwrap();
    assert_eq!(
        store.memory_progress("session").await.unwrap(),
        page.next_cursor.offset as u64
    );
    assert!(store
        .advance_memory_progress("session", 0, page.next_cursor.offset as u64)
        .await
        .is_err());
}

#[tokio::test]
async fn replay_paginates_without_skipping_global_offsets_or_repeating_facts() {
    let (_directory, store) = admitted_store().await;
    for sequence in 2..7 {
        store
            .append(
                &session(),
                vec![event(
                    sequence,
                    AgentEventPayload::MetricsUpdated(AgentRunMetrics::default()),
                )],
                &checkpoint(sequence),
                None,
            )
            .await
            .unwrap();
    }
    let mut cursor = None;
    let mut offsets = Vec::new();
    loop {
        let page = store
            .read_events(AgentSessionEventsParams {
                session: session(),
                after_cursor: cursor,
                limit: 2,
            })
            .await
            .unwrap();
        offsets.extend(page.events.iter().map(|fact| fact.cursor.offset));
        cursor = Some(page.next_cursor);
        if !page.has_more {
            break;
        }
    }
    assert_eq!(offsets.len(), 6);
    assert!(offsets.windows(2).all(|pair| pair[0] < pair[1]));
}

#[tokio::test]
async fn sealed_capture_keeps_clock_metadata_and_pages_source_payload_without_product_history() {
    use talos_agent_api::trajectory::TrajectoryPayload;
    let (_directory, store) = admitted_store().await;
    let (mut supplement, payload) = history_supplement();
    store.append_supplement(supplement.clone()).await.unwrap();
    supplement.clock_segments[0].observed_through_offset_ms = 5.0;
    store.append_supplement(supplement).await.unwrap();
    let page = seal_and_read_capture(&store).await;
    let capture = page
        .events
        .last()
        .unwrap()
        .history_supplement
        .as_ref()
        .unwrap();
    assert_eq!(capture.clock_segments.len(), 1);
    assert_eq!(capture.clock_segments[0].observed_through_offset_ms, 5.0);
    assert!(capture.payloads.is_empty());
    let mut ids = session();
    ids.workspace.root = Default::default();
    let mut offset = 0;
    let mut body = String::new();
    loop {
        let chunk = store
            .read_history_payload(agent_protocol::AgentExecutionPayloadParams {
                session: ids.clone(),
                identity: AgentTurnRef::new("session", "turn"),
                payload_id: "payload".into(),
                offset,
                limit: 17,
            })
            .await
            .unwrap();
        assert!(chunk.data.len() <= 17);
        body.push_str(&chunk.data);
        match chunk.next_offset {
            Some(next) => {
                assert!(next > offset);
                offset = next;
            }
            None => break,
        }
    }
    assert_eq!(
        serde_json::from_str::<TrajectoryPayload>(&body).unwrap(),
        payload
    );
    let mut other = session();
    other.workspace.user_id = "bob".into();
    assert!(store
        .read_history_payload(agent_protocol::AgentExecutionPayloadParams {
            session: other,
            identity: AgentTurnRef::new("session", "turn"),
            payload_id: "payload".into(),
            offset: 0,
            limit: 100
        })
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    store.clear(&session(), 0).await.unwrap();
    assert!(store
        .read_history_payload(agent_protocol::AgentExecutionPayloadParams {
            session: session(),
            identity: AgentTurnRef::new("session", "turn"),
            payload_id: "payload".into(),
            offset: 0,
            limit: 100
        })
        .await
        .unwrap_err()
        .is_code(ErrorCode::ResourceNotFound));
}

#[tokio::test]
async fn replay_of_more_than_four_mib_keeps_each_fact_and_page_within_wire_budgets() {
    let (_directory, store) = admitted_store().await;
    for sequence in 2..20 {
        let message = AgentMessage {
            message_id: format!("message-{sequence}"),
            turn_id: "turn".into(),
            role: AgentMessageRole::User,
            status: AgentMessageStatus::Completed,
            blocks: vec![talos_agent_api::AgentMessageBlock {
                block_id: format!("block-{sequence}"),
                status: talos_agent_api::AgentMessageBlockStatus::Completed,
                content: talos_agent_api::AgentMessageBlockContent::UserContent(
                    talos_agent_api::AgentUserContent::Text {
                        text: "x".repeat(300_000),
                    },
                ),
                started_at: 1,
                completed_at: Some(1),
            }],
            created_at: 1,
            completed_at: Some(1),
        };
        append_one(
            &store,
            sequence,
            AgentEventPayload::MessageCompleted(message),
            None,
        )
        .await
        .unwrap();
    }
    let mut cursor = None;
    let mut bytes = 0;
    let mut count = 0;
    let mut pages = 0;
    loop {
        let page = read_page(&store, &session(), cursor, 256).await;
        assert!(
            serde_json::to_vec(&page).unwrap().len() <= agent_protocol::MAX_EXECUTION_PAGE_BYTES
        );
        for fact in &page.events {
            let size = serde_json::to_vec(fact).unwrap().len();
            assert!(size <= agent_protocol::MAX_EXECUTION_EVENT_BYTES);
            bytes += size;
            count += 1;
        }
        cursor = Some(page.next_cursor);
        pages += 1;
        if !page.has_more {
            break;
        }
    }
    assert_eq!(count, 19);
    assert!(bytes > 4 * 1024 * 1024);
    assert!(pages >= 3);
}

#[tokio::test]
async fn overflowing_message_snapshot_keeps_last_safe_checkpoint_for_terminal_failure() {
    let (_directory, store) = admitted_store().await;
    let mut overflow = checkpoint(2);
    let AgentExecutionCommand::Input { params } = command() else {
        unreachable!()
    };
    let mut message = params.input;
    message.status = AgentMessageStatus::InProgress;
    message.completed_at = None;
    message.blocks = vec![talos_agent_api::AgentMessageBlock {
        block_id: "large".into(),
        status: talos_agent_api::AgentMessageBlockStatus::Running,
        content: talos_agent_api::AgentMessageBlockContent::AssistantText(
            talos_agent_api::AgentAssistantText {
                text: "x".repeat(agent_protocol::MAX_EXECUTION_EVENT_BYTES),
                phase: talos_agent_api::AgentAssistantTextPhase::FinalAnswer,
            },
        ),
        started_at: 1,
        completed_at: None,
    }];
    overflow.messages.push(message);
    let error = store
        .append(
            &session(),
            vec![event(
                2,
                AgentEventPayload::MetricsUpdated(Default::default()),
            )],
            &overflow,
            None,
        )
        .await
        .unwrap_err();
    assert!(error.is_code(ErrorCode::SessionBudgetExceeded));
    assert_eq!(
        store
            .checkpoint(&AgentTurnRef::new("session", "turn"))
            .await
            .unwrap()
            .unwrap()
            .last_sequence,
        1
    );
    store
        .append(
            &session(),
            vec![event(
                2,
                AgentEventPayload::TurnFailed(talos_agent_api::AgentTurnFailed {
                    error: error.to_api_error(),
                    retryable: false,
                }),
            )],
            &checkpoint(2),
            Some(finished_settlement()),
        )
        .await
        .unwrap();
    assert!(store
        .execution_state(&session())
        .await
        .unwrap()
        .unwrap()
        .active_turn
        .is_none());
}

#[tokio::test]
async fn waiting_private_reference_requires_its_exact_committed_fact_and_survives_restart() {
    verify_waiting_restart(false).await;
}

#[tokio::test]
async fn waiting_cancellation_survives_restart_and_settles_once() {
    verify_waiting_restart(true).await;
}

async fn verify_waiting_restart(cancel: bool) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("execution.sqlite");
    let store = SqliteExecutionStore::open(&path).await.unwrap();
    admit(&store).await;
    let waiting = event(
        2,
        AgentEventPayload::WaitingForInput(talos_agent_api::AgentPendingInput::Message {
            action_id: "action".into(),
            prompt: "Continue?".into(),
        }),
    );
    let reference = talos_agent_api::AgentContinuationRef {
        opaque_id: "private-execution-reference".into(),
    };
    let settlement = AgentExecutionSettlement::WaitingForInput {
        metrics: AgentRunMetrics::default(),
    };
    assert!(
        append_one(&store, 2, waiting.clone().payload, Some(settlement.clone()))
            .await
            .unwrap_err()
            .is_code(ErrorCode::Conflict)
    );
    assert_eq!(
        store.checkpoint(&waiting.identity).await.unwrap(),
        Some(checkpoint(1))
    );
    store
        .record_waiting_continuation(&session(), &waiting.identity, 2, &reference)
        .await
        .unwrap();
    assert!(store
        .waiting_continuation(&session(), &waiting.identity, 2)
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    let changed = talos_agent_api::AgentContinuationRef {
        opaque_id: "changed-private-reference".into(),
    };
    assert!(store
        .record_waiting_continuation(&session(), &waiting.identity, 2, &changed)
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    let mut wrong_sequence = waiting.clone();
    wrong_sequence.sequence = 3;
    assert!(store
        .append(
            &session(),
            vec![wrong_sequence],
            &checkpoint(3),
            Some(settlement.clone())
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    append_one(&store, 2, waiting.clone().payload, Some(settlement))
        .await
        .unwrap();
    store.pool.close().await;
    let store = SqliteExecutionStore::open(&path).await.unwrap();
    assert_eq!(
        store
            .waiting_continuation(&session(), &waiting.identity, 2)
            .await
            .unwrap(),
        reference
    );
    assert!(store
        .waiting_continuation(&session(), &waiting.identity, 3)
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    let page = read_page(&store, &session(), None, 10).await;
    let public_json = serde_json::to_string(&page).unwrap();
    assert!(!public_json.contains("private-execution-reference"));
    assert!(!public_json.contains("continuation"));
    // Ordinary waiting survives restart. Only a cancellation for this exact Turn
    // makes the checkpoint recoverable after a crash before cleanup.
    store
        .request_cancellation(&AgentTurnRef::new("session", "other"))
        .await
        .unwrap();
    assert!(!store.is_interrupted_turn(&waiting.identity).await.unwrap());
    let store = if cancel {
        store.request_cancellation(&waiting.identity).await.unwrap();
        store.request_cancellation(&waiting.identity).await.unwrap();
        store.pool.close().await;
        let store = SqliteExecutionStore::open(&path).await.unwrap();
        assert!(store.is_interrupted_turn(&waiting.identity).await.unwrap());
        store.recover_interrupted().await.unwrap();
        store.recover_interrupted().await.unwrap();
        let page = read_page(&store, &session(), None, 10).await;
        assert_eq!(page.events.len(), 3);
        assert!(
            matches!(&page.events[2].event.payload, AgentEventPayload::TurnFailed(failed) if failed.error.code == ErrorCode::Cancelled)
        );
        store
    } else {
        finish_turn(&store, &session(), "turn", 3).await;
        store.request_cancellation(&waiting.identity).await.unwrap();
        assert!(!store.is_interrupted_turn(&waiting.identity).await.unwrap());
        store
    };
    let private: (Option<i64>, Option<String>) = sqlx::query_as("SELECT waiting_sequence,provider_continuation_json FROM turn_checkpoints WHERE session_id='session' AND generation=0 AND turn_id='turn'").fetch_one(&store.pool).await.unwrap();
    assert_eq!(private, (None, None));
    assert!(store
        .waiting_continuation(&session(), &waiting.identity, 2)
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
}

fn finished_settlement() -> AgentExecutionSettlement {
    AgentExecutionSettlement::Finished {
        missing_registration: None,
        memory_usage: vec![],
        metrics: Default::default(),
    }
}

async fn append_one(
    store: &SqliteExecutionStore,
    seq: u64,
    payload: AgentEventPayload,
    settlement: Option<AgentExecutionSettlement>,
) -> TalosResult<()> {
    store
        .append(
            &session(),
            vec![event(seq, payload)],
            &checkpoint(seq),
            settlement,
        )
        .await
}

async fn read_page(
    store: &SqliteExecutionStore,
    scope: &AgentSessionContext,
    after_cursor: Option<agent_protocol::AgentSessionEventCursor>,
    limit: usize,
) -> agent_protocol::AgentSessionEventsResult {
    store
        .read_events(AgentSessionEventsParams {
            session: scope.clone(),
            after_cursor,
            limit,
        })
        .await
        .unwrap()
}

async fn finish_turn(
    store: &SqliteExecutionStore,
    scope: &AgentSessionContext,
    turn_id: &str,
    seq: u64,
) {
    let mut terminal = event(
        seq,
        AgentEventPayload::TurnCompleted(talos_agent_api::AgentTurnCompleted {
            stop_reason: talos_agent_api::AgentStopReason::EndTurn,
        }),
    );
    terminal.identity = AgentTurnRef::new(&scope.session_id, turn_id);
    store
        .append(
            scope,
            vec![terminal],
            &checkpoint(seq),
            Some(finished_settlement()),
        )
        .await
        .unwrap();
}

fn test_model_usage(
    request_id: &str,
    provider: &str,
    id: &str,
    completed_at: i64,
) -> agent_protocol::AgentMemoryModelUsage {
    agent_protocol::AgentMemoryModelUsage {
        request_id: request_id.into(),
        model_ref: talos_types::ModelRef {
            provider: provider.into(),
            id: id.into(),
        },
        usage: talos_types::TokenUsage {
            input_tokens: 2,
            output_tokens: 1,
            total_tokens: 3,
            ..Default::default()
        },
        completed_at,
        timezone: "Asia/Shanghai".into(),
    }
}

#[path = "open_current_tests.rs"]
mod open_current;

#[path = "history_window_tests.rs"]
mod history_window;

#[path = "dream_tests.rs"]
mod dream;

#[path = "session_title_tests.rs"]
mod session_title;

#[path = "capture_capacity_tests.rs"]
mod capture_capacity_tests;

#[path = "runtime_lease_tests.rs"]
mod runtime_lease;

#[path = "fork_tests.rs"]
mod fork;

#[tokio::test]
async fn talos_db_store_places_history_and_worktree_lock_under_data_dir() {
    let directory = tempfile::tempdir().unwrap();
    let data_dir = directory.path().join("data");
    let db_path = data_dir.join("talos.db");
    let store = SqliteExecutionStore::open(&db_path).await.unwrap();
    admit(&store).await;
    let _lock = store.lock_worktree_mutations().unwrap();
    assert!(data_dir.join("history").is_dir());
    assert!(data_dir.join("talos.db.worktrees.lock").exists());
    assert!(!data_dir.join("worker").exists());
}
