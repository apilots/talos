use super::{run_migrations, test_migrations_dir};

use std::sync::Arc;

#[tokio::test]
async fn event_generation_preserves_unmapped_history_without_reassigning_it() {
    let storage = Arc::new(crate::sqlite_helpers::sqlite_before_migration(202612200011).await);
    let pool = storage.pool();
    let usage = serde_json::to_string(&talos_types::SessionUsage::default()).unwrap();
    sqlx::query(r#"INSERT INTO agent_events(event_seq,session_id,turn_id,sequence,occurred_at,persisted_at,payload_json,history_generation) VALUES (15,'s','t',1,1,1,'{"type":"turnStarted","data":{}}',7)"#)
        .execute(pool).await.unwrap();
    let error = run_migrations(pool, &test_migrations_dir())
        .await
        .unwrap_err();
    assert!(error
        .to_string()
        .contains("restore missing Session bindings"));
    // Restoring the original owner and generation lets the same event transfer once.
    sqlx::query("INSERT INTO sessions(session_key,user_id,agent_id,workspace_id,source_type,source_provider,environment_json,conf_json,usage_json,created_at,last_activity,history_generation,execution_node_id) VALUES ('s','u','agent','workspace','http','http','null','{}',?,1,1,7,'node')")
        .bind(usage).execute(pool).await.unwrap();
    for _ in 0..2 {
        run_migrations(pool, &test_migrations_dir()).await.unwrap();
    }
    assert!(sqlx::query("DELETE FROM sessions WHERE session_key='s'")
        .execute(pool)
        .await
        .is_err());
    let copies:i64=sqlx::query_scalar("SELECT count(*) FROM pending_handoffs WHERE owner='u' AND node='node' AND resource='s' AND kind='timeline'").fetch_one(pool).await.unwrap();
    assert_eq!(copies, 1);
    let body: String = sqlx::query_scalar("SELECT json_extract(payload,'$.rows') FROM pending_handoffs WHERE resource='s' AND json_extract(payload,'$.generation')=7 AND kind='timeline'")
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
    run_migrations(pool, &test_migrations_dir()).await.unwrap();
    let (node, body): (String, String) = sqlx::query_as("SELECT node,json_extract(payload,'$.rows') FROM pending_handoffs WHERE resource='s' AND json_extract(payload,'$.generation')=7 AND kind='timeline'").fetch_one(pool).await.unwrap();
    assert_eq!(node, "node");
    let value: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(value[0]["id"], 15);
    assert_eq!(value[0]["offset"], 42);
    assert_eq!(value[0]["seq"], 1);

    run_migrations(pool, &test_migrations_dir()).await.unwrap();
    let generation: i64 =
        sqlx::query_scalar("SELECT json_extract(payload,'$.generation') FROM pending_handoffs WHERE resource='s' AND kind='execution_authority'")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(generation, 7);
    let server_generation_columns: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM pragma_table_info('sessions') WHERE name IN ('history_generation','fork_copied_through','delivered_offset')").fetch_one(pool).await.unwrap();
    assert_eq!(server_generation_columns, 0);
    let retired: i64 = sqlx::query_scalar("SELECT count(*) FROM sqlite_master WHERE name IN ('session_transfers','legacy_project_details','legacy_agent_details','session_loops','session_goals')").fetch_one(pool).await.unwrap();
    assert_eq!(retired, 0);
    let details: i64 = sqlx::query_scalar("SELECT count(*) FROM pragma_table_info('sessions') WHERE name IN ('legacy_title','legacy_pinned','conf_json','environment_json','usage_json','message_count','latest_turn_seq','current_directory','child_tree_imported')").fetch_one(pool).await.unwrap();
    assert_eq!(details, 0);
}
