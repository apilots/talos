//! Delivery acknowledgements consume the owning runtime's durable journal and ledger.
use super::*;
use crate::execution::test_fixtures::{checkpoint, command, event, session, start};
use crate::session::{SessionStore, SqliteSessionStore};
use agent_protocol::{AgentExecutionCommand, AgentExecutionSettlement};
use talos_agent_api::{AgentEventPayload, AgentRunMetrics, AgentStopReason, AgentTurnCompleted};

fn request() -> SessionTimelineRequest {
    SessionTimelineRequest {
        session_id: "session".into(),
        provider_kind: session().provider_kind,
        bound_agent_id: session().bound_agent_id,
        delivery: true,
        ..Default::default()
    }
}

async fn fixture(compaction: bool) -> (tempfile::TempDir, SqliteExecutionStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteExecutionStore::open(&dir.path().join("execution.sqlite"))
        .await
        .unwrap();
    if compaction {
        let context = agent_protocol::AgentContext {
            tree_identity: talos_types::SessionTreeIdentity::Primary,
            history_cursor: None,
            session: session(),
            turn_id: "turn".into(),
            project_id: None,
            working_directory: None,
            environment: None,
            model: None,
            model_selection: talos_types::ModelSelection::without_reasoning(
                talos_types::ModelRef {
                    provider: "test".into(),
                    id: "test".into(),
                },
            ),
            permission_mode: None,
        };
        store
            .admit(
                &session(),
                &AgentExecutionCommand::Compaction {
                    context: Box::new(context),
                },
                vec![event(
                    1,
                    AgentEventPayload::TurnStarted(talos_agent_api::AgentTurnStarted {}),
                )],
                &checkpoint(1),
            )
            .await
            .unwrap();
    } else {
        start(&store, "session", None, 1).await;
        let AgentExecutionCommand::Input { params } = command() else {
            unreachable!()
        };
        store
            .append(
                &session(),
                vec![event(2, AgentEventPayload::MessageCompleted(params.input))],
                &checkpoint(2),
                None,
            )
            .await
            .unwrap();
    }
    let sessions = SqliteSessionStore::new(std::sync::Arc::new(store.storage.clone()))
        .await
        .unwrap();
    let mut record = crate::test_support::test_session_record("session");
    record.provider_kind = session().provider_kind;
    record.bound_agent_id = session().bound_agent_id;
    record.user_id = "alice".into();
    record.workspace_id = "workspace".into();
    sessions.insert_session_record(&record).await.unwrap();
    (dir, store)
}

async fn message_count(store: &SqliteExecutionStore) -> u64 {
    let sessions = SqliteSessionStore::new(std::sync::Arc::new(store.storage.clone()))
        .await
        .unwrap();
    sessions
        .load_hydrated_session("session")
        .await
        .unwrap()
        .unwrap()
        .message_count
}

async fn finish(store: &SqliteExecutionStore, sequence: u64, failed: bool) -> i64 {
    let payload = if failed {
        AgentEventPayload::TurnFailed(talos_agent_api::AgentTurnFailed {
            error: TalosError::new(ErrorCode::Cancelled, "Cancelled.").to_api_error(),
            retryable: false,
        })
    } else {
        AgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason: AgentStopReason::EndTurn,
        })
    };
    store
        .append(
            &session(),
            vec![event(sequence, payload)],
            &checkpoint(sequence),
            Some(AgentExecutionSettlement::Finished {
                missing_registration: None,
                memory_usage: vec![],
                metrics: AgentRunMetrics {
                    usage: talos_types::TokenUsage {
                        total_tokens: 23,
                        ..Default::default()
                    },
                    ..Default::default()
                },
            }),
        )
        .await
        .unwrap();
    sqlx::query_scalar("SELECT MAX(event_offset) FROM execution_events WHERE session_id='session'")
        .fetch_one(&store.pool)
        .await
        .unwrap()
}

async fn acknowledge(store: &SqliteExecutionStore, offset: i64) {
    let page = store
        .session_timeline(
            "alice",
            SessionTimelineRequest {
                acknowledge_offset: Some(offset),
                after_execution_event_offset: Some(0),
                ..request()
            },
        )
        .await
        .unwrap();
    assert_eq!(page.delivered_offset, offset);
}

async fn settle(store: &SqliteExecutionStore, offset: i64) {
    store
        .session_timeline(
            "alice",
            SessionTimelineRequest {
                settled_offset: Some(offset),
                ..request()
            },
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn empty_delivery_does_not_wait_for_an_unrelated_writer() {
    let (_dir, store) = fixture(false).await;
    let mut writer = store.pool.acquire().await.unwrap();
    sqlx::query("BEGIN IMMEDIATE")
        .execute(&mut *writer)
        .await
        .unwrap();
    let read = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        store.session_timeline("alice", request()),
    )
    .await;
    sqlx::query("ROLLBACK").execute(&mut *writer).await.unwrap();
    assert_eq!(read.unwrap().unwrap().delivered_offset, 0);
}

#[tokio::test]
async fn acknowledged_journal_cursor_replays_without_creating_another_fact() {
    let (_dir, store) = fixture(false).await;
    let offset = finish(&store, 3, false).await;
    for _ in 0..2 {
        acknowledge(&store, offset).await;
    }
    let page = store.session_timeline("alice", request()).await.unwrap();
    assert_eq!(page.previous_offset, Some(offset));
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM execution_events WHERE session_id='session'")
            .fetch_one(&store.pool)
            .await
            .unwrap();
    assert_eq!(count, 3);
    assert!(store
        .session_timeline(
            "alice",
            SessionTimelineRequest {
                after_execution_event_offset: Some(offset + 1),
                acknowledge_offset: Some(offset + 2),
                ..request()
            }
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    assert!(store
        .session_timeline(
            "alice",
            SessionTimelineRequest {
                acknowledge_offset: Some(offset + 1000),
                ..request()
            }
        )
        .await
        .is_err());
}

#[tokio::test]
async fn terminal_effects_survive_restart_until_acknowledged_and_settled() {
    let (dir, store) = fixture(false).await;
    let offset = finish(&store, 3, false).await;
    assert!(store
        .session_timeline(
            "alice",
            SessionTimelineRequest {
                settled_offset: Some(offset),
                ..request()
            }
        )
        .await
        .is_err());
    acknowledge(&store, offset).await;
    store.pool.close().await;
    let reopened = SqliteExecutionStore::open(&dir.path().join("execution.sqlite"))
        .await
        .unwrap();
    let page = reopened
        .session_timeline(
            "alice",
            SessionTimelineRequest {
                pending_effects: true,
                ..request()
            },
        )
        .await
        .unwrap();
    assert_eq!(page.pending.len(), 1);
    assert_eq!(page.pending[0].offset, offset);
    assert_eq!(page.pending[0].turn_id, "turn");
    assert!(page.pending[0].completed);
    for _ in 0..2 {
        settle(&reopened, offset).await;
        acknowledge(&reopened, offset).await;
    }
    assert!(reopened
        .session_timeline(
            "alice",
            SessionTimelineRequest {
                pending_effects: true,
                ..request()
            }
        )
        .await
        .unwrap()
        .pending
        .is_empty());
    let ledger: Vec<(String, i64)> =
        sqlx::query_as("SELECT usage_kind,total_tokens FROM turn_usage")
            .fetch_all(&reopened.pool)
            .await
            .unwrap();
    assert_eq!(ledger, vec![("turn".into(), 23)]);
}

#[tokio::test]
async fn completion_counts_messages_once_and_clear_fences_old_cursors() {
    let (_dir, store) = fixture(false).await;
    assert_eq!(message_count(&store).await, 0);
    let offset = finish(&store, 3, false).await;
    acknowledge(&store, offset).await;
    settle(&store, offset).await;
    assert_eq!(message_count(&store).await, 2);
    store.clear(&session(), 0).await.unwrap();
    assert!(store.session_timeline("alice", request()).await.is_err());
    let current = store
        .session_timeline(
            "alice",
            SessionTimelineRequest {
                generation: 1,
                pending_effects: true,
                ..request()
            },
        )
        .await
        .unwrap();
    assert_eq!(current.delivered_offset, 0);
    assert!(current.pending.is_empty());
    assert_eq!(message_count(&store).await, 0);
    let ledger: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM turn_usage")
        .fetch_one(&store.pool)
        .await
        .unwrap();
    assert_eq!(ledger, 1);
}

#[tokio::test]
async fn failed_turn_does_not_count_messages_or_leave_turn_usage() {
    let (_dir, store) = fixture(false).await;
    let offset = finish(&store, 3, true).await;
    acknowledge(&store, offset).await;
    let pending = store
        .session_timeline(
            "alice",
            SessionTimelineRequest {
                pending_effects: true,
                ..request()
            },
        )
        .await
        .unwrap();
    assert!(!pending.pending[0].completed);
    assert_eq!(message_count(&store).await, 0);
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM turn_usage WHERE usage_kind='turn'")
        .fetch_one(&store.pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
}

#[tokio::test]
async fn foreign_account_agent_and_generation_cannot_acknowledge_another_journal() {
    let (_dir, store) = fixture(false).await;
    let offset = finish(&store, 3, false).await;
    for (user, bound_agent_id, generation) in [
        ("bob", session().bound_agent_id, 0),
        ("alice", Some("other".into()), 0),
        ("alice", session().bound_agent_id, 1),
    ] {
        assert!(store
            .session_timeline(
                user,
                SessionTimelineRequest {
                    provider_kind: session().provider_kind,
                    bound_agent_id,
                    generation,
                    acknowledge_offset: Some(offset),
                    ..request()
                }
            )
            .await
            .is_err());
    }
    assert_eq!(
        store
            .session_timeline("alice", request())
            .await
            .unwrap()
            .delivered_offset,
        0
    );
}

#[tokio::test]
async fn compaction_has_a_model_call_ledger_without_counting_a_user_turn() {
    let (_dir, store) = fixture(true).await;
    let offset = finish(&store, 2, false).await;
    for _ in 0..2 {
        acknowledge(&store, offset).await;
        settle(&store, offset).await;
    }
    let row: (String, i64, Option<String>) =
        sqlx::query_as("SELECT usage_kind,total_tokens,turn_id FROM turn_usage")
            .fetch_one(&store.pool)
            .await
            .unwrap();
    assert_eq!(row, ("compact".into(), 23, None));
    assert_eq!(message_count(&store).await, 0);
}

#[tokio::test]
async fn clear_and_retirement_preserve_unapplied_terminal_effects() {
    for retire in [false, true] {
        let (_dir, store) = fixture(false).await;
        let offset = finish(&store, 3, false).await;
        acknowledge(&store, offset).await;
        let error = if retire {
            store.retire(&session()).await
        } else {
            store.clear(&session(), 0).await
        }
        .unwrap_err();
        assert!(error.is_code(ErrorCode::Conflict));
        assert_eq!(
            store
                .session_timeline(
                    "alice",
                    SessionTimelineRequest {
                        pending_effects: true,
                        ..request()
                    }
                )
                .await
                .unwrap()
                .pending
                .len(),
            1
        );
        settle(&store, offset).await;
        if retire {
            store.retire(&session()).await.unwrap();
        } else {
            store.clear(&session(), 0).await.unwrap();
        }
    }
}

#[tokio::test]
async fn normal_and_compaction_usage_replay_after_restart_is_counted_once() {
    for compaction in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("execution.sqlite");
        let store = SqliteExecutionStore::open(&db_path).await.unwrap();
        if compaction {
            let context = agent_protocol::AgentContext {
                tree_identity: talos_types::SessionTreeIdentity::Primary,
                history_cursor: None,
                session: session(),
                turn_id: "turn".into(),
                project_id: None,
                working_directory: None,
                environment: None,
                model: None,
                model_selection: talos_types::ModelSelection::without_reasoning(
                    talos_types::ModelRef {
                        provider: "test".into(),
                        id: "test".into(),
                    },
                ),
                permission_mode: None,
            };
            store
                .admit(
                    &session(),
                    &AgentExecutionCommand::Compaction {
                        context: Box::new(context),
                    },
                    vec![event(
                        1,
                        AgentEventPayload::TurnStarted(talos_agent_api::AgentTurnStarted {}),
                    )],
                    &checkpoint(1),
                )
                .await
                .unwrap();
        } else {
            start(&store, "session", None, 1).await;
            let AgentExecutionCommand::Input { params } = command() else {
                unreachable!()
            };
            store
                .append(
                    &session(),
                    vec![event(2, AgentEventPayload::MessageCompleted(params.input))],
                    &checkpoint(2),
                    None,
                )
                .await
                .unwrap();
        }
        let sessions = SqliteSessionStore::new(std::sync::Arc::new(store.storage.clone()))
            .await
            .unwrap();
        let mut record = crate::test_support::test_session_record("session");
        record.provider_kind = session().provider_kind;
        record.bound_agent_id = session().bound_agent_id;
        record.user_id = "alice".into();
        record.workspace_id = "workspace".into();
        sessions.insert_session_record(&record).await.unwrap();

        let offset = finish(&store, if compaction { 2 } else { 3 }, false).await;
        acknowledge(&store, offset).await;
        settle(&store, offset).await;
        store.pool.close().await;

        let reopened = SqliteExecutionStore::open(&db_path).await.unwrap();
        acknowledge(&reopened, offset).await;
        settle(&reopened, offset).await;
        let rows: Vec<(String, i64, String)> =
            sqlx::query_as("SELECT usage_kind, total_tokens, last_request_id FROM turn_usage")
                .fetch_all(&reopened.pool)
                .await
                .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].1, 23);
        if compaction {
            assert_eq!(rows[0].0, "compact");
            assert!(
                rows[0].2.starts_with("execution-compact:session:0:"),
                "unexpected compact request id: {}",
                rows[0].2
            );
        } else {
            assert_eq!(rows[0].0, "turn");
            assert!(
                rows[0].2.starts_with("execution:session:0:"),
                "unexpected turn request id: {}",
                rows[0].2
            );
        }
    }
}
