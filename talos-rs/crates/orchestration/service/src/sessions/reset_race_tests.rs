//! Real SQLite resets between terminal selection and canonical event reduction.
use super::*;
use crate::test_support::test_session_record;

use talos_store::session::{SessionRecord, SessionStore};

async fn reset_fixture() -> (
    tempfile::TempDir,
    Arc<SqliteSessionStore>,
    SessionHistoryService,
    Arc<test_support::JournalProbe>,
) {
    let home = tempfile::tempdir().unwrap();
    let storage = Arc::new(CountingStorage::new(
        SqliteStorage::new_with_max_connections(
            home.path().join("history.db").to_str().unwrap(),
            2,
        )
        .await
        .unwrap(),
    ));
    run_test_migrations(storage.inner.pool()).await;
    let store = Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap());
    store
        .insert_session_record(&SessionRecord {
            workspace_id: "workspace".into(),
            title: "Reset race".into(),
            user_id: "user".into(),
            ..test_session_record("session-1")
        })
        .await
        .unwrap();
    complete_numbered_turns(&store, [1]).await;
    let history = SessionHistoryService::new(Arc::new(TimelineEventService::new(store.clone())));
    (
        home,
        store,
        history.clone(),
        history.event_service.probe.clone(),
    )
}

async fn clear_execution_history(store: &SqliteSessionStore) {
    let journal = store.test_journal().await;
    let context = agent_protocol::AgentSessionContext {
        session_id: "session-1".into(),
        ..talos_store::test_fixtures::session()
    };
    let generation = journal
        .execution
        .execution_state(&context)
        .await
        .unwrap()
        .unwrap()
        .history_cursor
        .history_generation;
    journal.execution.clear(&context, generation).await.unwrap();
}

async fn barrier(pause: &test_support::TerminalReadPause) {
    tokio::time::timeout(std::time::Duration::from_secs(5), pause.reached.notified())
        .await
        .expect("history must reach the terminal selection barrier");
}

#[tokio::test]
async fn concurrent_reset_restarts_a_cursorless_history_page() {
    let (_home, store, history, storage) = reset_fixture().await;
    let pause = storage.pause_terminal_reads(1);
    let reader = tokio::spawn(async move { history.read("session-1", None, Some(10)).await });
    barrier(&pause).await;
    clear_execution_history(&store).await;
    pause.proceed.notify_one();
    let page = reader.await.unwrap().unwrap();
    assert_eq!(
        page,
        talos_agent_api::SessionHistoryResponse {
            history_generation: Some(1),
            data: vec![],
            next_cursor: None,
            last_stable_event_id: None,
        }
    );
}

#[tokio::test]
async fn concurrent_reset_invalidates_an_existing_history_cursor() {
    let (_home, store, history, storage) = reset_fixture().await;
    complete_numbered_turns(&store, [2]).await;
    let cursor = history
        .read("session-1", None, Some(1))
        .await
        .unwrap()
        .next_cursor
        .unwrap();
    let pause = storage.pause_terminal_reads(1);
    let reader =
        tokio::spawn(async move { history.read("session-1", Some(&cursor), Some(10)).await });
    barrier(&pause).await;
    clear_execution_history(&store).await;
    pause.proceed.notify_one();
    assert_eq!(
        reader.await.unwrap().unwrap_err().error_code(),
        talos_error::ErrorCode::InvalidRequest
    );
}

#[tokio::test]
async fn missing_checkpoint_tail_in_the_same_generation_still_fails() {
    let (_home, store, history, storage) = reset_fixture().await;
    let pause = storage.pause_terminal_reads(1);
    let reader = tokio::spawn(async move { history.read("session-1", None, Some(10)).await });
    barrier(&pause).await;
    talos_store::test_fixtures::truncate_event_log(
        &store.test_journal().await.execution,
        "session-1",
    )
    .await;
    pause.proceed.notify_one();
    assert_eq!(
        reader.await.unwrap().unwrap_err().error_code(),
        talos_error::ErrorCode::InternalError
    );
}

#[tokio::test]
async fn repeated_resets_exhaust_the_bounded_history_read_attempts() {
    let (_home, store, history, storage) = reset_fixture().await;
    let pause = storage.pause_terminal_reads(3);
    let reader = tokio::spawn(async move { history.read("session-1", None, Some(10)).await });
    for generation in 1..=3 {
        barrier(&pause).await;
        clear_execution_history(&store).await;
        commit_completed_turn(
            store.as_ref(),
            AgentTurnRef::new("session-1", format!("turn-{}", generation + 1)),
            &format!("{}", generation + 1),
        )
        .await;
        pause.proceed.notify_one();
    }
    assert_eq!(
        reader.await.unwrap().unwrap_err().error_code(),
        talos_error::ErrorCode::Conflict
    );
}

#[tokio::test]
async fn reset_invalidates_a_descending_history_cursor() {
    use talos_types::SessionHistorySort::Desc;
    let (_home, store, history, _storage) = reset_fixture().await;
    complete_numbered_turns(&store, [2]).await;
    let cursor = history
        .read_sorted("session-1", None, Some(1), Desc)
        .await
        .unwrap()
        .next_cursor
        .unwrap();
    clear_execution_history(&store).await;
    assert_eq!(
        history
            .read_sorted("session-1", Some(&cursor), Some(1), Desc)
            .await
            .unwrap_err()
            .error_code(),
        talos_error::ErrorCode::EventCursorExpired
    );
}
