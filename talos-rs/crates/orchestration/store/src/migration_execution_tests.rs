//! Execution-owned source data remains recoverable until its Worker acknowledges import.
use super::*;
use crate::sqlite_helpers::sqlite_before_migration;

#[tokio::test]
async fn execution_cutover_stages_orphans_and_retires_product_columns_idempotently() {
    let storage = sqlite_before_migration(202612200001).await;
    let pool = storage.pool();
    // The last released Server schema stores history, counts and delivery
    // projection together; none of the PR's intermediate tables exist here.
    sqlx::query("INSERT INTO sessions(session_key,user_id,agent_id,workspace_id,source_type,source_provider,environment_json,conf_json,usage_json,created_at,last_activity,execution_node_id,history_generation,fork_copied_through,message_count) VALUES('s','owner','a','ws','http','http','null','{}','{}',1,1,'offline',2,5,4)")
        .execute(pool).await.unwrap();
    sqlx::query("INSERT INTO worker_projection_cursors(session_id,execution_node_id,history_generation,worker_offset) VALUES('s','offline',2,7)")
        .execute(pool).await.unwrap();
    sqlx::query("INSERT INTO profile_turn_usage(user_id,usage_kind,session_id,turn_id,last_request_id,model_provider,model_id,input_tokens,output_tokens,total_tokens,usage_available,finalized,timezone) VALUES('owner','turn','missing','t','r','p','m',3,2,5,1,1,'UTC')")
        .execute(pool).await.unwrap();
    for _ in 0..2 {
        run_migrations(pool, &test_migrations_dir()).await.unwrap();
    }
    let removed: i64 = sqlx::query_scalar("SELECT count(*) FROM sqlite_master WHERE name IN ('profile_turn_usage','profile_message_usage','settlement_receipts')")
        .fetch_one(pool).await.unwrap();
    assert_eq!(removed, 0);
    let columns: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info('sessions')")
        .fetch_all(pool)
        .await
        .unwrap();
    for field in [
        "history_generation",
        "fork_copied_through",
        "delivered_offset",
    ] {
        assert!(!columns.iter().any(|column| column == field));
    }
    let authority: (i64,i64,i64,i64) = sqlx::query_as("SELECT json_extract(payload,'$.generation'),json_extract(payload,'$.fork'),json_extract(payload,'$.delivered'),json_extract(payload,'$.messages[0].messages') FROM pending_handoffs WHERE kind='execution_authority'")
        .fetch_one(pool).await.unwrap();
    assert_eq!(authority, (2, 5, 7, 4));
    let orphan: (String,String,i64) = sqlx::query_as("SELECT owner,node,json_extract(payload,'$.rows[0].total_tokens') FROM pending_handoffs WHERE kind='profile_usage'")
        .fetch_one(pool).await.unwrap();
    assert_eq!(orphan, ("owner".into(), "".into(), 5));
}
