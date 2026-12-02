use crate::test_support::{ProjectTestWorkerEvents, TestWorkerEvents};
use std::sync::Arc;

use talos_agent_api::{
    AgentEvent, AgentEventPayload, AgentMessage, AgentMessageBlock, AgentMessageBlockContent,
    AgentMessageBlockStatus, AgentMessageRole, AgentMessageStatus, AgentStopReason,
    AgentTurnCompleted, AgentTurnRef,
};
use talos_storage::SqliteStorage;
use talos_store::session::{AgentExecutionStore, DatabaseSessionStore};

use super::SessionHistoryService;
use crate::test_support::{
    canonical_completed_message_events, commit_test_running_turn, run_test_migrations,
};
use crate::TimelineEventService;

#[path = "test_support.rs"]
mod test_support;
use test_support::CountingStorage;

#[path = "reset_race_tests.rs"]
mod reset_race_tests;

async fn fixture() -> (
    Arc<DatabaseSessionStore>,
    SessionHistoryService,
    Arc<CountingStorage>,
) {
    let storage = Arc::new(CountingStorage::new(
        SqliteStorage::new_with_max_connections(":memory:", 1)
            .await
            .expect("test storage should open"),
    ));
    run_test_migrations(storage.inner.pool()).await;
    let store = Arc::new(
        DatabaseSessionStore::new(storage.clone())
            .await
            .expect("Session Store should initialize"),
    );
    let event_service = Arc::new(TimelineEventService::new(store.clone()));
    (store, SessionHistoryService::new(event_service), storage)
}

#[tokio::test]
async fn completed_history_reads_terminal_metrics_beyond_the_first_event_page() {
    let (store, history, _) = fixture().await;
    let identity = AgentTurnRef::new("session-long", "turn-long");
    let user = completed_message(
        &identity,
        "user-long",
        AgentMessageRole::User,
        AgentMessageBlockContent::UserContent(talos_agent_api::AgentUserContent::Text {
            text: "complete a long analysis".to_string(),
        }),
    );
    let admission = commit_test_running_turn(store.as_ref(), identity.clone(), user).await;
    let mut sequence = admission.events.last().unwrap().sequence;
    let mut metrics = talos_agent_api::AgentRunMetrics::default();
    // Exercise the UI checkpoint page boundary without a transaction per token.
    let mut batch = Vec::new();
    for duration in 1..=10_001 {
        metrics.duration_ms = Some(duration);
        sequence += 1;
        batch.push(AgentEvent {
            identity: identity.clone(),
            sequence,
            occurred_at: 12,
            payload: AgentEventPayload::MetricsUpdated(metrics.clone()),
        });
        if batch.len() == 256 || duration == 10_001 {
            store
                .project_test_events(TestWorkerEvents::new(std::mem::take(&mut batch)))
                .await
                .unwrap();
        }
    }
    let terminal = store
        .project_test_events(TestWorkerEvents::new(vec![AgentEvent {
            identity: identity.clone(),
            sequence: sequence + 1,
            occurred_at: 13,
            payload: AgentEventPayload::TurnCompleted(AgentTurnCompleted {
                stop_reason: AgentStopReason::EndTurn,
            }),
        }]))
        .await
        .map(|commit| {
            commit
                .events
                .into_iter()
                .last()
                .expect("terminal Worker projection")
        })
        .unwrap();
    let turns = history
        .read(&identity.session_id, None, Some(1))
        .await
        .unwrap()
        .data;
    assert_eq!(
        (
            turns[0].identity.clone(),
            turns[0].completed_event_seq,
            match &turns[0].result {
                talos_agent_api::AgentRunResult::Completed(output) => Some(output.metrics.clone()),
                talos_agent_api::AgentRunResult::Failed(_) => None,
            }
        ),
        (identity, terminal.event_seq, Some(metrics)),
    );
}

fn completed_message(
    identity: &AgentTurnRef,
    message_id: &str,
    role: AgentMessageRole,
    content: AgentMessageBlockContent,
) -> AgentMessage {
    AgentMessage {
        message_id: message_id.to_string(),
        turn_id: identity.turn_id.clone(),
        role,
        status: AgentMessageStatus::Completed,
        blocks: vec![AgentMessageBlock {
            block_id: format!("{message_id}-block"),
            status: AgentMessageBlockStatus::Completed,
            content,
            started_at: 10,
            completed_at: Some(11),
        }],
        created_at: 10,
        completed_at: Some(11),
    }
}

async fn commit_completed_turn(store: &DatabaseSessionStore, identity: AgentTurnRef, suffix: &str) {
    let user = completed_message(
        &identity,
        &format!("user-{suffix}"),
        AgentMessageRole::User,
        AgentMessageBlockContent::UserContent(talos_agent_api::AgentUserContent::Text {
            text: format!("question-{suffix}"),
        }),
    );
    let admission = commit_test_running_turn(store, identity.clone(), user).await;
    let assistant = completed_message(
        &identity,
        &format!("assistant-{suffix}"),
        AgentMessageRole::Agent,
        AgentMessageBlockContent::AssistantText(talos_agent_api::AgentAssistantText {
            phase: talos_agent_api::AgentAssistantTextPhase::FinalAnswer,
            text: format!("answer-{suffix}"),
        }),
    );
    let assistant_events = canonical_completed_message_events(
        identity.clone(),
        assistant,
        admission
            .events
            .last()
            .expect("admission should persist events")
            .sequence
            + 1,
    );
    let terminal_sequence = assistant_events
        .last()
        .expect("assistant lifecycle should contain events")
        .sequence
        + 1;
    for event in assistant_events {
        store
            .project_test_events(TestWorkerEvents::new(vec![event]))
            .await
            .expect("assistant message lifecycle should commit");
    }
    let terminal = store
        .project_test_events(TestWorkerEvents::new(vec![AgentEvent {
            identity,
            sequence: terminal_sequence,
            occurred_at: 13,
            payload: AgentEventPayload::TurnCompleted(AgentTurnCompleted {
                stop_reason: AgentStopReason::EndTurn,
            }),
        }]))
        .await
        .expect("terminal event should commit");
    store
        .complete_worker_settlement(&terminal.cursor)
        .await
        .expect("history fixture settlement should complete");
}

#[tokio::test]
async fn history_reduces_only_canonical_events_into_complete_turns() {
    let (store, history, _) = fixture().await;
    let identity = AgentTurnRef::new("session-1", "turn-1");
    commit_completed_turn(store.as_ref(), identity.clone(), "1").await;

    let response = history
        .read("session-1", None, Some(10))
        .await
        .expect("canonical history should load");

    assert_eq!(response.data.len(), 1);
    assert_eq!(response.data[0].identity, identity);
    let messages = match &response.data[0].result {
        talos_agent_api::AgentRunResult::Completed(output) => &output.messages,
        other => panic!("expected completed history Turn, got {other:?}"),
    };
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].message_id, "user-1");
    assert_eq!(messages[1].message_id, "assistant-1");
    assert_eq!(response.next_cursor, None);
}

#[tokio::test]
async fn history_notice_reads_do_not_grow_per_turn() {
    let (store, history, storage) = fixture().await;
    commit_completed_turn(
        store.as_ref(),
        AgentTurnRef::new("session-1", "turn-1"),
        "1",
    )
    .await;
    storage.take_notice_reads();
    history.read("session-1", None, Some(100)).await.unwrap();
    let single_turn_reads = storage.take_notice_reads();

    for suffix in ["2", "3"] {
        commit_completed_turn(
            store.as_ref(),
            AgentTurnRef::new("session-1", format!("turn-{suffix}")),
            suffix,
        )
        .await;
    }
    let warning = publish_warning(&history, AgentTurnRef::new("session-1", "turn-2")).await;
    commit_completed_turn(
        store.as_ref(),
        AgentTurnRef::new("foreign", "turn-2"),
        "foreign",
    )
    .await;
    publish_warning(&history, AgentTurnRef::new("foreign", "turn-2")).await;
    storage.take_notice_reads();
    let page = history.read("session-1", None, Some(100)).await.unwrap();
    let page_reads = storage.take_notice_reads();
    assert_eq!(
        page.data
            .into_iter()
            .map(|turn| (turn.identity.turn_id, turn.notices))
            .collect::<Vec<_>>(),
        vec![
            ("turn-1".to_string(), vec![]),
            ("turn-2".to_string(), vec![warning]),
            ("turn-3".to_string(), vec![])
        ],
    );
    assert_eq!((single_turn_reads, page_reads), (1, 1));
}

#[tokio::test]
async fn history_does_not_load_a_long_running_turn() {
    let (store, history, storage) = fixture().await;
    let identity = AgentTurnRef::new("session-long-running", "turn-running");
    let admission = commit_test_running_turn(
        store.as_ref(),
        identity.clone(),
        completed_message(
            &identity,
            "user-running",
            AgentMessageRole::User,
            AgentMessageBlockContent::UserContent(talos_agent_api::AgentUserContent::Text {
                text: "continue working".into(),
            }),
        ),
    )
    .await;
    let mut sequence = admission.events.last().unwrap().sequence;
    for duration in 1..=2050 {
        sequence += 1;
        store
            .project_test_events(TestWorkerEvents::new(vec![AgentEvent {
                identity: identity.clone(),
                sequence,
                occurred_at: 12,
                payload: AgentEventPayload::MetricsUpdated(talos_agent_api::AgentRunMetrics {
                    duration_ms: Some(duration),
                    ..Default::default()
                }),
            }]))
            .await
            .unwrap();
    }
    storage.take_event_rows();
    let empty = history
        .read(&identity.session_id, None, Some(10))
        .await
        .unwrap();
    assert_eq!(
        empty,
        talos_agent_api::SessionHistoryResponse {
            data: Vec::new(),
            next_cursor: None,
            last_stable_event_id: None,
        }
    );
    assert_eq!(storage.take_event_rows(), 0);

    // A completed Turn from another Session must never appear in this page.
    commit_completed_turn(
        store.as_ref(),
        AgentTurnRef::new("foreign", "completed"),
        "foreign",
    )
    .await;
    let terminal = store
        .project_test_events(TestWorkerEvents::new(vec![AgentEvent {
            identity: identity.clone(),
            sequence: sequence + 1,
            occurred_at: 13,
            payload: AgentEventPayload::TurnFailed(talos_agent_api::AgentTurnFailed {
                error: talos_error::ApiError::new(talos_error::ErrorCode::InternalError),
                retryable: false,
            }),
        }]))
        .await
        .map(|commit| {
            commit
                .events
                .into_iter()
                .last()
                .expect("terminal Worker projection")
        })
        .unwrap();
    let expected = history
        .read(&identity.session_id, None, Some(10))
        .await
        .unwrap();
    assert_eq!(expected.data.len(), 1);
    assert!(matches!(
        expected.data[0].result,
        talos_agent_api::AgentRunResult::Failed(_)
    ));
    let next = AgentTurnRef::new(&identity.session_id, "next-running");
    commit_test_running_turn(
        store.as_ref(),
        next.clone(),
        completed_message(
            &next,
            "next-user",
            AgentMessageRole::User,
            AgentMessageBlockContent::UserContent(talos_agent_api::AgentUserContent::Text {
                text: "next".into(),
            }),
        ),
    )
    .await;
    assert_eq!(
        history
            .read(&identity.session_id, None, Some(10))
            .await
            .unwrap(),
        expected
    );
    assert_eq!(
        expected.last_stable_event_id,
        Some(crate::timeline::TimelineEventId::from_seq(terminal.event_seq).to_string())
    );
}

#[tokio::test]
async fn history_notice_limits_apply_per_turn_without_poisoning_the_previous_page() {
    let (store, history, _) = fixture().await;
    for suffix in ["1", "2"] {
        commit_completed_turn(
            store.as_ref(),
            AgentTurnRef::new("session-1", format!("turn-{suffix}")),
            suffix,
        )
        .await;
    }
    let first = publish_warning(&history, AgentTurnRef::new("session-1", "turn-1")).await;
    let mut second = Vec::new();
    for _ in 0..1024 {
        second.push(publish_warning(&history, AgentTurnRef::new("session-1", "turn-2")).await);
    }
    let full = history.read("session-1", None, Some(10)).await.unwrap();
    assert_eq!(
        full.data
            .into_iter()
            .map(|turn| turn.notices)
            .collect::<Vec<_>>(),
        vec![vec![first.clone()], second]
    );
    publish_warning(&history, AgentTurnRef::new("session-1", "turn-2")).await;
    let page = history.read("session-1", None, Some(1)).await.unwrap();
    assert_eq!(page.data[0].notices, vec![first]);
    let error = history
        .read("session-1", page.next_cursor.as_deref(), Some(1))
        .await
        .unwrap_err();
    assert_eq!(error.error_code(), talos_error::ErrorCode::InternalError);
}

#[tokio::test]
async fn notice_batches_support_a_full_page_and_reject_oversized_requests() {
    let (store, history, storage) = fixture().await;
    let identity = AgentTurnRef::new("session-1", "turn-1");
    commit_completed_turn(store.as_ref(), identity.clone(), "1").await;
    let warning = publish_warning(&history, identity.clone()).await;
    let mut identities: Vec<_> = (0..999)
        .map(|index| AgentTurnRef::new("session-1", format!("missing-{index}")))
        .collect();
    identities.push(identity.clone());
    storage.take_reads();
    assert!(store
        .list_turn_notices(&[], warning.event_seq)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(storage.take_reads(), 0);
    let records = store
        .list_turn_notices(&identities, warning.event_seq)
        .await
        .unwrap();
    assert_eq!(
        records,
        vec![talos_store::session::TimelineEventRecord {
            event_seq: warning.event_seq,
            persisted_at: warning.persisted_at,
            event: warning.event,
        }]
    );
    assert_eq!(storage.take_reads(), 1);
    identities.push(identity);
    let error = store
        .list_turn_notices(&identities, warning.event_seq)
        .await
        .unwrap_err();
    assert_eq!(error.error_code(), talos_error::ErrorCode::InvalidRequest);
}

async fn publish_warning(
    history: &SessionHistoryService,
    identity: AgentTurnRef,
) -> talos_agent_api::TimelineEvent {
    history
        .event_service
        .publish_notice(talos_agent_api::TimelineSystemNotice {
            identity,
            occurred_at: 14,
            notice: talos_agent_api::AgentSystemNotice {
                level: talos_types::TalosTimelineNoticeLevel::Warning,
                content: talos_agent_api::SystemNoticeContent::Error(talos_error::ApiError::new(
                    talos_error::ErrorCode::InternalError,
                )),
            },
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn failed_git_placement_survives_later_completed_turns_and_pagination() {
    use talos_agent_api::{
        AgentSystemNotice, GitPlacementAction, GitPlacementNotice, GitPlacementStatus,
        SystemNoticeContent, TimelineSystemNotice,
    };
    let (store, history, _) = fixture().await;
    let session = "placement-history";
    commit_completed_turn(store.as_ref(), AgentTurnRef::new(session, "first"), "1").await;
    let failed = history
        .event_service
        .publish_notice(TimelineSystemNotice {
            identity: AgentTurnRef::new(session, "unadmitted"),
            occurred_at: 14,
            notice: AgentSystemNotice {
                level: talos_types::TalosTimelineNoticeLevel::Error,
                content: SystemNoticeContent::GitPlacement(GitPlacementNotice {
                    operation_id: "placement-failure".into(),
                    action: GitPlacementAction::Branch,
                    status: GitPlacementStatus::Failed {
                        error: talos_error::ApiError::new(talos_error::ErrorCode::Conflict),
                    },
                }),
            },
        })
        .await
        .unwrap();
    // While the failure is later than stable history, recovery owns its replay.
    assert!(history.read(session, None, Some(1)).await.unwrap().data[0]
        .preceding_notices
        .is_empty());
    commit_completed_turn(store.as_ref(), AgentTurnRef::new(session, "later"), "2").await;
    let first = history.read(session, None, Some(1)).await.unwrap();
    assert!(first.data[0].preceding_notices.is_empty());
    let later = history
        .read(session, first.next_cursor.as_deref(), Some(1))
        .await
        .unwrap();
    assert_eq!(later.data[0].preceding_notices, vec![failed.clone()]);
    assert!(later.data[0].notices.is_empty());

    commit_completed_turn(store.as_ref(), AgentTurnRef::new(session, "newest"), "3").await;
    let newest = history
        .read_sorted(
            session,
            None,
            Some(1),
            talos_types::SessionHistorySort::Desc,
        )
        .await
        .unwrap();
    assert!(newest.data[0].preceding_notices.is_empty());
    let later = history
        .read_sorted(
            session,
            newest.next_cursor.as_deref(),
            Some(2),
            talos_types::SessionHistorySort::Desc,
        )
        .await
        .unwrap();
    assert_eq!(later.data[0].identity.turn_id, "later");
    assert_eq!(later.data[0].preceding_notices, vec![failed]);
    assert!(later.data[1].preceding_notices.is_empty());
}

#[tokio::test]
async fn history_cursor_keeps_a_fixed_high_water_mark() {
    let (store, history, _) = fixture().await;
    commit_completed_turn(
        store.as_ref(),
        AgentTurnRef::new("session-1", "turn-1"),
        "1",
    )
    .await;
    commit_completed_turn(
        store.as_ref(),
        AgentTurnRef::new("session-1", "turn-2"),
        "2",
    )
    .await;

    let first = history
        .read("session-1", None, Some(1))
        .await
        .expect("first history page should load");
    let cursor = first
        .next_cursor
        .as_deref()
        .expect("another completed Turn should produce a cursor");
    let late_warning = publish_warning(&history, AgentTurnRef::new("session-1", "turn-2")).await;
    commit_completed_turn(
        store.as_ref(),
        AgentTurnRef::new("session-1", "turn-3"),
        "3",
    )
    .await;

    let second = history
        .read("session-1", Some(cursor), Some(10))
        .await
        .expect("second history page should load");

    assert_eq!(first.data[0].identity.turn_id, "turn-1");
    assert_eq!(second.data.len(), 1);
    assert_eq!(second.data[0].identity.turn_id, "turn-2");
    assert_eq!(second.next_cursor, None);
    assert!(second.data[0].notices.is_empty());
    let fresh = history.read("session-1", None, Some(10)).await.unwrap();
    assert_eq!(fresh.data[1].notices, vec![late_warning]);
}

#[tokio::test]
async fn history_cursor_rejects_a_nonterminal_page_boundary() {
    let (store, history, _) = fixture().await;
    let identity = AgentTurnRef::new("session-1", "turn-1");
    let admission = commit_test_running_turn(
        store.as_ref(),
        identity.clone(),
        completed_message(
            &identity,
            "user-1",
            AgentMessageRole::User,
            AgentMessageBlockContent::UserContent(talos_agent_api::AgentUserContent::Text {
                text: "question".to_string(),
            }),
        ),
    )
    .await;
    let high_water = admission
        .events
        .last()
        .expect("admission has a tail")
        .event_seq;
    let nonterminal_boundary = admission.events[0].event_seq;
    let cursor = super::format_history_cursor(
        high_water,
        nonterminal_boundary,
        talos_types::SessionHistorySort::Asc,
    );

    let error = history
        .read("session-1", Some(&cursor), Some(10))
        .await
        .expect_err("forged nonterminal history boundary must fail");

    assert_eq!(error.error_code(), talos_error::ErrorCode::InvalidRequest);
}

#[tokio::test]
async fn history_reduces_only_returned_turns() {
    let (store, history, storage) = fixture().await;
    for suffix in ["1", "2", "3"] {
        commit_completed_turn(
            store.as_ref(),
            AgentTurnRef::new("session-1", format!("turn-{suffix}")),
            suffix,
        )
        .await;
    }
    storage.take_checkpoint_reads();
    let page = history.read("session-1", None, Some(1)).await.unwrap();
    let checkpoints = storage.take_checkpoint_reads();
    assert_eq!(
        (page.data.len(), page.next_cursor.is_some(), checkpoints),
        (1, true, 1)
    );
}

#[tokio::test]
async fn descending_history_keeps_snapshot_and_newest_replay_boundary() {
    use talos_types::SessionHistorySort::{Asc, Desc};
    let (store, history, storage) = fixture().await;
    for suffix in ["1", "2", "3"] {
        commit_completed_turn(
            store.as_ref(),
            AgentTurnRef::new("session-1", format!("turn-{suffix}")),
            suffix,
        )
        .await;
    }
    storage.take_checkpoint_reads();
    let first = history
        .read_sorted("session-1", None, Some(2), Desc)
        .await
        .unwrap();
    assert_eq!(storage.take_checkpoint_reads(), 2);
    assert_eq!(
        first
            .data
            .iter()
            .map(|turn| turn.identity.turn_id.as_str())
            .collect::<Vec<_>>(),
        vec!["turn-3", "turn-2"]
    );
    assert_eq!(
        first.last_stable_event_id,
        Some(
            crate::timeline::TimelineEventId::from_seq(first.data[0].completed_event_seq)
                .to_string()
        )
    );
    let cursor = first.next_cursor.unwrap();
    assert_eq!(
        history
            .read_sorted("session-1", Some(&cursor), Some(2), Asc)
            .await
            .unwrap_err()
            .error_code(),
        talos_error::ErrorCode::InvalidRequest
    );
    publish_warning(&history, AgentTurnRef::new("session-1", "turn-1")).await;
    commit_completed_turn(
        store.as_ref(),
        AgentTurnRef::new("session-1", "turn-4"),
        "4",
    )
    .await;
    let older = history
        .read_sorted("session-1", Some(&cursor), Some(2), Desc)
        .await
        .unwrap();
    assert_eq!(
        (
            older.data.len(),
            older.data[0].identity.turn_id.as_str(),
            older.next_cursor,
            older.data[0].notices.len()
        ),
        (1, "turn-1", None, 0)
    );
}

#[tokio::test]
async fn descending_history_does_not_reduce_the_lookahead() {
    use talos_types::SessionHistorySort::Desc;
    let (store, history, storage) = fixture().await;
    for suffix in ["1", "2"] {
        commit_completed_turn(
            store.as_ref(),
            AgentTurnRef::new("session-1", format!("turn-{suffix}")),
            suffix,
        )
        .await;
    }
    storage.take_checkpoint_reads();
    let page = history
        .read_sorted("session-1", None, Some(1), Desc)
        .await
        .unwrap();
    assert_eq!(
        (
            page.data[0].identity.turn_id.as_str(),
            page.next_cursor.is_some(),
            storage.take_checkpoint_reads()
        ),
        ("turn-2", true, 1)
    );
}
