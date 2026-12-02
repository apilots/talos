use super::*;
use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use talos_agent_api::{ActiveTurnState, AgentPendingInput};

async fn query_store() -> (DatabaseSessionStore, Arc<SqliteStorage>, tempfile::TempDir) {
    let directory = tempfile::tempdir().unwrap();
    let storage = Arc::new(
        SqliteStorage::new_with_max_connections(
            directory.path().join("queries.db").to_str().unwrap(),
            1,
        )
        .await
        .unwrap(),
    );
    run_migrations(storage.pool(), &test_migrations_dir())
        .await
        .unwrap();
    let store = DatabaseSessionStore::new(storage.clone()).await.unwrap();
    store
        .insert_session_record(&session_record())
        .await
        .unwrap();
    (store, storage, directory)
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
async fn active_payload_reads_do_not_scan_turn_history() {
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
    assert_eq!(large.unwrap().events[0].sequence, 2052);
    assert!(
        large_steps <= small_steps + 1000,
        "projection grew from {small_steps} to {large_steps} SQLite steps"
    );
}

#[tokio::test]
async fn active_payload_point_reads_preserve_visibility_and_missing_payload_errors() {
    let (store, storage, _directory) = query_store().await;
    for result in active_reads(&store).await {
        assert_eq!(result.unwrap(), None);
    }
    let mut events = admission();
    let mut waiting = fact(
        14,
        3,
        AgentEventPayload::WaitingForInput(AgentPendingInput::Message {
            action_id: "action-1".into(),
            prompt: "Continue?".into(),
        }),
    );
    waiting.settlement = Some(AgentExecutionSettlement::WaitingForInput {
        execution_model: None,
        metrics: AgentRunMetrics::default(),
    });
    events.push(waiting);
    let committed = store.project_worker_events(params(events)).await.unwrap();
    let expected = committed.active_turn.unwrap();
    assert_eq!(expected.current_action_id.as_deref(), Some("action-1"));
    for result in active_reads(&store).await {
        assert_eq!(result.unwrap(), Some(expected.clone()));
    }
    storage.execute("INSERT INTO sync_import_stages(id,hub_id,account_id,session_id,version_json,base_generation,base_event_seq) VALUES (1,'hub','account','session-1','{}',0,0)", &[]).await.unwrap();
    storage
        .execute("UPDATE agent_events SET import_id=1 WHERE sequence=3", &[])
        .await
        .unwrap();
    for result in active_reads(&store).await {
        assert!(result.is_err());
    }
    storage
        .execute("UPDATE sync_import_stages SET published=1 WHERE id=1", &[])
        .await
        .unwrap();
    for result in active_reads(&store).await {
        assert_eq!(result.unwrap(), Some(expected.clone()));
    }
    storage
        .execute(
            "UPDATE sessions SET history_generation=1 WHERE session_key='session-1'",
            &[],
        )
        .await
        .unwrap();
    for result in active_reads(&store).await {
        assert!(result.is_err());
    }
    storage
        .execute(
            "UPDATE sessions SET history_generation=0 WHERE session_key='session-1'",
            &[],
        )
        .await
        .unwrap();
    storage
        .execute("DELETE FROM agent_events WHERE sequence=3", &[])
        .await
        .unwrap();
    for result in active_reads(&store).await {
        assert!(result.is_err());
    }
    storage
        .execute("UPDATE agent_active_turns SET state='running'", &[])
        .await
        .unwrap();
    let mut expected = expected;
    expected.state = ActiveTurnState::Running;
    expected.current_action_id = None;
    for result in active_reads(&store).await {
        assert_eq!(result.unwrap(), Some(expected.clone()));
    }
}

#[tokio::test]
async fn projection_tail_ignores_other_generations_turns_and_unpublished_imports() {
    let (store, storage, _directory) = query_store().await;
    store
        .project_worker_events(params(admission()))
        .await
        .unwrap();
    storage.execute("INSERT INTO sync_import_stages(id,hub_id,account_id,session_id,version_json,base_generation,base_event_seq) VALUES (1,'hub','account','session-1','{}',0,0)", &[]).await.unwrap();
    storage.execute("INSERT INTO agent_events(session_id,history_generation,turn_id,sequence,occurred_at,persisted_at,payload_json,import_id) VALUES ('session-1',1,'turn-1',99,10,10,'{}',0),('session-1',0,'other-turn',99,10,10,'{}',0),('session-1',0,'turn-1',99,10,10,'{}',1)", &[]).await.unwrap();
    let committed = store
        .project_worker_events(params(vec![fact(
            14,
            3,
            AgentEventPayload::MetricsUpdated(AgentRunMetrics::default()),
        )]))
        .await
        .unwrap();
    assert_eq!(committed.events[0].sequence, 3);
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
async fn active_payload_point_reads_preserve_orphan_retention_visibility() {
    let (store, storage, _directory) = query_store().await;
    storage
        .execute("DELETE FROM sessions WHERE session_key='session-1'", &[])
        .await
        .unwrap();
    let payload = serde_json::to_string(&AgentEventPayload::WaitingForInput(
        AgentPendingInput::Message {
            action_id: "retained-action".into(),
            prompt: "Continue?".into(),
        },
    ))
    .unwrap();
    storage.execute("INSERT INTO agent_events(event_seq,session_id,turn_id,sequence,occurred_at,persisted_at,payload_json) VALUES (1,'session-1','turn-1',1,10,10,?)", &[&payload]).await.unwrap();
    storage.execute("INSERT INTO agent_active_turns(session_id,turn_id,state,last_event_seq,updated_at) VALUES ('session-1','turn-1','waiting_for_input',1,10)", &[]).await.unwrap();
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
