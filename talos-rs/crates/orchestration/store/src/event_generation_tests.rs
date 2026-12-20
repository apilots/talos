use super::{run_migrations, test_migrations_dir};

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
    for _ in 0..2 {
        assert!(run_migrations(pool, &test_migrations_dir()).await.is_err());
    }
    let original: (i64, String) = sqlx::query_as(
        "SELECT event_seq,payload_json FROM agent_events WHERE session_id='s' AND history_generation=7",
    ).fetch_one(pool).await.unwrap();
    assert_eq!(
        original,
        (15, r#"{"type":"turnStarted","data":{}}"#.to_owned())
    );
    let applied: i64 =
        sqlx::query_scalar("SELECT count(*) FROM _sqlx_migrations WHERE version >= 202612200011")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(applied, 0);

    crate::sqlite_helpers::migrate_before(pool, 202612200013).await;
    let body: String = sqlx::query_scalar("SELECT body FROM session_transfers WHERE session_id='s' AND generation=7 AND kind='timeline'")
        .fetch_one(pool).await.unwrap();
    let value: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(value[0]["id"], 15);
    assert!(value[0]["unmapped"].is_object());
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
    assert!(run_migrations(pool, &test_migrations_dir()).await.is_err());
    crate::sqlite_helpers::migrate_before(pool, 202612200013).await;
    let (node, body): (String, String) = sqlx::query_as("SELECT node_id,body FROM session_transfers WHERE session_id='s' AND generation=7 AND kind='timeline'").fetch_one(pool).await.unwrap();
    assert_eq!(node, "node");
    let value: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(value[0]["id"], 15);
    assert_eq!(value[0]["offset"], 42);
    assert_eq!(value[0]["seq"], 1);

    // Re-run the final migration after the previous release acknowledged this batch.
    sqlx::query(
        "DELETE FROM session_transfers WHERE session_id='s' AND generation=7 AND node_id='node'",
    )
    .execute(pool)
    .await
    .unwrap();
    run_migrations(pool, &test_migrations_dir()).await.unwrap();
    run_migrations(pool, &test_migrations_dir()).await.unwrap();
    let generation: i64 =
        sqlx::query_scalar("SELECT history_generation FROM sessions WHERE session_key='s'")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(generation, 7);
    let retired: i64 = sqlx::query_scalar("SELECT count(*) FROM sqlite_master WHERE name IN ('session_transfers','legacy_project_details','legacy_agent_details','session_loops','session_goals')").fetch_one(pool).await.unwrap();
    assert_eq!(retired, 0);
    let details: i64 = sqlx::query_scalar("SELECT count(*) FROM pragma_table_info('sessions') WHERE name IN ('legacy_title','legacy_pinned','conf_json','environment_json','usage_json','message_count','latest_turn_seq','current_directory','child_tree_imported')").fetch_one(pool).await.unwrap();
    assert_eq!(details, 0);
}
