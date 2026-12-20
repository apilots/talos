use super::{run_migrations, test_migrations_dir};
use crate::session::{AgentExecutionStore, DatabaseSessionStore};
use std::sync::Arc;

#[tokio::test]
async fn event_generation_preserves_unmapped_history_without_reassigning_it() {
    let storage = Arc::new(crate::sqlite_helpers::sqlite_before_migration(202612200011).await);
    let pool = storage.pool();
    let usage = serde_json::to_string(&talos_types::SessionUsage::default()).unwrap();
    sqlx::query("INSERT INTO sessions(session_key,user_id,agent_id,workspace_id,source_type,source_provider,environment_json,conf_json,usage_json,created_at,last_activity,history_generation,execution_node_id) VALUES ('s','u','agent','workspace','http','http','null','{}',?,1,1,7,'node')")
        .bind(usage).execute(pool).await.unwrap();
    sqlx::query(r#"INSERT INTO agent_events(event_seq,session_id,turn_id,sequence,occurred_at,persisted_at,payload_json,history_generation) VALUES (15,'s','t',1,1,1,'{"type":"turnStarted","data":{}}',7)"#)
        .execute(pool).await.unwrap();
    run_migrations(pool, &test_migrations_dir()).await.unwrap();
    run_migrations(pool, &test_migrations_dir()).await.unwrap();
    let store = DatabaseSessionStore::new(storage.clone()).await.unwrap();
    assert!(store.pending_timeline_batch("s", "node", 7).await.is_err());
    assert!(store.pending_timeline_batch("s", "other", 7).await.is_err());
    let body: String = sqlx::query_scalar("SELECT body FROM session_transfers WHERE session_id='s' AND generation=7 AND kind='timeline'")
        .fetch_one(pool).await.unwrap();
    let value: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(value[0]["id"], 15);
    assert!(value[0]["unmapped"].is_object());
    assert!(store
        .pending_timeline_batch("s", "node", 8)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn mapped_timeline_is_transferred_only_to_its_bound_worker() {
    let storage = Arc::new(crate::sqlite_helpers::sqlite_before_migration(202612200011).await);
    let pool = storage.pool();
    let usage = serde_json::to_string(&talos_types::SessionUsage::default()).unwrap();
    sqlx::query("INSERT INTO sessions(session_key,user_id,agent_id,workspace_id,source_type,source_provider,environment_json,conf_json,usage_json,created_at,last_activity,history_generation,execution_node_id) VALUES ('s','u','agent','workspace','http','http','null','{}',?,1,1,7,'node')")
        .bind(usage).execute(pool).await.unwrap();
    sqlx::query(r#"INSERT INTO agent_events(event_seq,session_id,turn_id,sequence,occurred_at,persisted_at,payload_json,history_generation) VALUES (15,'s','t',1,1,1,'{"type":"turnStarted","data":{}}',7)"#)
        .execute(pool).await.unwrap();
    sqlx::query("INSERT INTO worker_event_projection(session_id,history_generation,worker_offset,product_event_seq,event_fingerprint,execution_purpose) VALUES ('s',7,42,15,'fingerprint','\"turn\"')")
        .execute(pool).await.unwrap();
    run_migrations(pool, &test_migrations_dir()).await.unwrap();
    let store = DatabaseSessionStore::new(storage.clone()).await.unwrap();
    assert!(store.pending_timeline_batch("s", "wrong", 7).await.is_err());
    let (batch, positions) = store
        .pending_timeline_batch("s", "node", 7)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(positions.len(), 1);
    assert_eq!(
        (
            positions[0].event_seq,
            positions[0].worker_offset,
            positions[0].sequence
        ),
        (15, Some(42), Some(1))
    );
    store
        .confirm_timeline_batch("s", "wrong", 7, batch)
        .await
        .unwrap();
    assert!(store
        .pending_timeline_batch("s", "node", 7)
        .await
        .unwrap()
        .is_some());
    store
        .confirm_timeline_batch("s", "node", 7, batch)
        .await
        .unwrap();
    assert!(store
        .pending_timeline_batch("s", "node", 7)
        .await
        .unwrap()
        .is_none());
}
