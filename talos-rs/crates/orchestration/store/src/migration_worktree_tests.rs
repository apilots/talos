use super::*;
use crate::session::{DatabaseSessionStore, SessionStore};
use sqlx::Row;
use std::sync::Arc;
use talos_storage::SqliteStorage;

#[tokio::test]
async fn product_binding_removal_preserves_session_metadata() {
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    crate::sqlite_helpers::migrate_before(storage.pool(), 202612010002).await;
    let record = crate::test_support::test_session_record("preserved-session");
    sqlx::query(
        "INSERT INTO sessions(session_key,agent_id,workspace_id,user_id,source_type,source_provider,environment_json,conf_json,usage_json,created_at,last_activity,worktree_binding_json) VALUES (?, 'default','default','user-1','system','system','null','{}','{}',1,1,'{}')",
    ).bind(&record.id)
    .execute(storage.pool())
    .await
    .unwrap();
    run_migrations(storage.pool(), &test_migrations_dir())
        .await
        .unwrap();
    let store = DatabaseSessionStore::new(storage.clone()).await.unwrap();
    let columns = sqlx::query("PRAGMA table_info(sessions)")
        .fetch_all(storage.pool())
        .await
        .unwrap();
    assert!(!columns
        .iter()
        .any(|row| row.get::<String, _>("name") == "worktree_binding_json"));
    assert_eq!(
        store.get_session_record(&record.id).await.unwrap(),
        Some(record.into_binding())
    );
}
