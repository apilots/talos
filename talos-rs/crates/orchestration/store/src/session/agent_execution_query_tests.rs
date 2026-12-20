use super::*;
use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use talos_agent_api::ActiveTurnState;

async fn query_store() -> (DatabaseSessionStore, Arc<SqliteStorage>, tempfile::TempDir) {
    file_backed_session_store(
        "queries.db",
        &crate::test_support::test_session_record("session-1"),
    )
    .await
}

// Count VM work on this test's single connection, without wall-clock thresholds.
async fn sqlite_steps<T>(
    storage: &SqliteStorage,
    operation: impl Future<Output = T>,
) -> (T, usize) {
    let steps = Arc::new(AtomicUsize::new(0));
    let observed = steps.clone();
    {
        let mut connection = storage.pool().acquire().await.unwrap();
        connection
            .lock_handle()
            .await
            .unwrap()
            .set_progress_handler(100, move || {
                observed.fetch_add(100, Ordering::Relaxed);
                true
            });
    }
    let result = operation.await;
    let mut connection = storage.pool().acquire().await.unwrap();
    connection
        .lock_handle()
        .await
        .unwrap()
        .remove_progress_handler();
    (result, steps.load(Ordering::Relaxed))
}

async fn active_reads(
    store: &DatabaseSessionStore,
) -> [TalosResult<Option<AgentActiveTurnRecord>>; 2] {
    let direct = store.get_agent_active_turn("session-1").await;
    let mut snapshot = store.storage.begin_read_transaction().await.unwrap();
    let transactional = load_active_turn(snapshot.as_mut(), "session-1").await;
    snapshot.commit().await.unwrap();
    [direct, transactional]
}

async fn add_turn_events(storage: &SqliteStorage, first: u64, last: u64) {
    storage.execute(
        "WITH RECURSIVE numbers(n) AS (SELECT CAST(?1 AS INTEGER) UNION ALL SELECT n+1 FROM numbers WHERE n<CAST(?2 AS INTEGER))
         INSERT INTO agent_events(session_id,history_generation,turn_id,sequence,occurred_at,persisted_at,payload_json)
         SELECT 'session-1',0,'turn-1',n,10,10,'{}' FROM numbers",
        &[&first.to_string(), &last.to_string()],
    ).await.unwrap();
}

#[tokio::test]
async fn active_action_reads_do_not_scan_turn_history() {
    let (store, storage, _directory) = query_store().await;
    let committed = store
        .project_worker_events(params(admission()))
        .await
        .unwrap();
    let (small, small_steps) = sqlite_steps(&storage, active_reads(&store)).await;
    add_turn_events(&storage, 3, 2050).await;
    let (large, large_steps) = sqlite_steps(&storage, active_reads(&store)).await;
    for result in small.into_iter().chain(large) {
        assert_eq!(result.unwrap(), committed.active_turn);
    }
    assert!(
        large_steps <= small_steps + 1000,
        "active reads grew from {small_steps} to {large_steps} SQLite steps"
    );
}

#[tokio::test]
async fn projecting_the_next_sequence_does_not_scan_turn_history() {
    let (store, storage, _directory) = query_store().await;
    store
        .project_worker_events(params(admission()))
        .await
        .unwrap();
    let (small, small_steps) = sqlite_steps(
        &storage,
        store.project_worker_events(params(vec![fact(
            14,
            3,
            AgentEventPayload::MetricsUpdated(AgentRunMetrics::default()),
        )])),
    )
    .await;
    small.unwrap();
    add_turn_events(&storage, 4, 2051).await;
    let (large, large_steps) = sqlite_steps(
        &storage,
        store.project_worker_events(params(vec![fact(
            20,
            2052,
            AgentEventPayload::MetricsUpdated(AgentRunMetrics::default()),
        )])),
    )
    .await;
    assert_eq!(large.unwrap().events[0].event.sequence, 2052);
    assert!(
        large_steps <= small_steps + 1000,
        "projection grew from {small_steps} to {large_steps} SQLite steps"
    );
}

async fn assert_active(store: &DatabaseSessionStore, expected: Option<&AgentActiveTurnRecord>) {
    for result in active_reads(store).await {
        assert_eq!(result.unwrap().as_ref(), expected);
    }
}

async fn exec(storage: &SqliteStorage, sql: &str) {
    storage.execute(sql, &[]).await.unwrap();
}

#[tokio::test]
async fn active_action_point_reads_preserve_visibility_and_missing_position_errors() {
    let (store, storage, _directory) = query_store().await;
    assert_active(&store, None).await;
    let mut events = admission();
    events.push(waiting_fact(AgentRunMetrics::default()));
    let committed = store.project_worker_events(params(events)).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT payload_json FROM agent_events WHERE session_id='session-1' AND sequence=3"
        )
        .fetch_one(storage.pool())
        .await
        .unwrap(),
        "null"
    );
    let expected = committed.active_turn.unwrap();
    assert_eq!(expected.current_action_id.as_deref(), Some("action-1"));
    assert_active(&store, Some(&expected)).await;
    exec(&storage, "INSERT INTO sync_import_stages(id,hub_id,account_id,session_id,version_json,base_generation,base_event_seq) VALUES (1,'hub','account','session-1','{}',0,0)").await;
    exec(
        &storage,
        "UPDATE agent_events SET import_id=1 WHERE sequence=3",
    )
    .await;
    for result in active_reads(&store).await {
        assert!(result.is_err());
    }
    exec(
        &storage,
        "UPDATE sync_import_stages SET published=1 WHERE id=1",
    )
    .await;
    assert_active(&store, Some(&expected)).await;
    exec(
        &storage,
        "UPDATE sessions SET history_generation=1 WHERE session_key='session-1'",
    )
    .await;
    for result in active_reads(&store).await {
        assert!(result.is_err());
    }
    exec(
        &storage,
        "UPDATE sessions SET history_generation=0 WHERE session_key='session-1'",
    )
    .await;
    exec(&storage, "DELETE FROM agent_events WHERE sequence=3").await;
    for result in active_reads(&store).await {
        assert!(result.is_err());
    }
    exec(&storage, "UPDATE agent_active_turns SET state='running'").await;
    let mut expected = expected;
    expected.state = ActiveTurnState::Running;
    expected.current_action_id = None;
    assert_active(&store, Some(&expected)).await;
}

#[tokio::test]
async fn projection_tail_ignores_other_generations_turns_and_unpublished_imports() {
    let (store, storage, _directory) = query_store().await;
    let initial = store
        .project_worker_events(params(admission()))
        .await
        .unwrap();
    storage.execute("INSERT INTO sync_import_stages(id,hub_id,account_id,session_id,version_json,base_generation,base_event_seq) VALUES (1,'hub','account','session-1','{}',0,0)", &[]).await.unwrap();
    storage.execute("INSERT INTO agent_events(session_id,history_generation,turn_id,sequence,occurred_at,persisted_at,payload_json,import_id) VALUES ('session-1',1,'turn-1',99,10,10,'{}',0),('session-1',0,'other-turn',99,10,10,'{}',0),('session-1',0,'turn-1',99,10,10,'{}',1)", &[]).await.unwrap();
    let identity = &initial.events[0].event.identity;
    let tail = initial.events[1].event_seq;
    let committed = store
        .project_worker_events(params(vec![fact(
            14,
            3,
            AgentEventPayload::MetricsUpdated(AgentRunMetrics::default()),
        )]))
        .await
        .unwrap();
    assert_eq!(committed.events[0].event.sequence, 3);
    // A later append must not advance a captured page or decode another Turn.
    let page = store
        .timeline_positions(Some("session-1"), initial.events[0].event_seq, 32)
        .await
        .unwrap();
    let bounded = page
        .iter()
        .take_while(|position| position.event_seq <= tail)
        .filter(|position| &position.identity == identity)
        .map(|position| (position.event_seq, position.sequence))
        .collect::<Vec<_>>();
    assert_eq!(
        bounded,
        initial.events[1..]
            .iter()
            .map(|event| (event.event_seq, Some(event.event.sequence)))
            .collect::<Vec<_>>()
    );
    assert!(page.iter().any(|position| position.event_seq > tail));
    storage
        .execute("UPDATE sync_import_stages SET published=1 WHERE id=1", &[])
        .await
        .unwrap();
    let error = store
        .project_worker_events(params(vec![fact(
            20,
            4,
            AgentEventPayload::MetricsUpdated(AgentRunMetrics::default()),
        )]))
        .await
        .unwrap_err();
    assert!(error.is_code(ErrorCode::Conflict));
    assert_eq!(
        store.worker_event_cursor("session-1").await.unwrap(),
        Some(committed.cursor)
    );
}

#[tokio::test]
async fn active_action_point_reads_preserve_orphan_retention_visibility() {
    let (store, storage, _directory) = query_store().await;
    storage
        .execute("DELETE FROM sessions WHERE session_key='session-1'", &[])
        .await
        .unwrap();
    exec(&storage,"INSERT INTO agent_events(event_seq,session_id,turn_id,sequence,occurred_at,persisted_at,payload_json) VALUES (1,'session-1','turn-1',1,10,10,'null')").await;
    exec(&storage,"INSERT INTO agent_active_turns(session_id,turn_id,state,last_event_seq,updated_at,current_action_id) VALUES ('session-1','turn-1','waiting_for_input',1,10,'retained-action')").await;
    for result in active_reads(&store).await {
        assert_eq!(
            result.unwrap().unwrap().current_action_id.as_deref(),
            Some("retained-action")
        );
    }
    storage.execute("INSERT INTO session_event_retention(session_id,through_generation,deleted) VALUES ('session-1',0,1)", &[]).await.unwrap();
    for result in active_reads(&store).await {
        assert!(result.is_err());
    }
}
