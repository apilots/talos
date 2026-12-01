use super::*;
use crate::session::{DatabaseSessionStore, SessionStore};
use sqlx::Row;
use std::sync::Arc;
use talos_storage::SqliteStorage;

#[tokio::test]
async fn product_binding_removal_preserves_session_metadata() {
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let migrations = sqlx::migrate::Migrator::new(test_migrations_dir())
        .await
        .unwrap();
    let prior = sqlx::migrate::Migrator {
        migrations: std::borrow::Cow::Owned(
            migrations
                .iter()
                .filter(|migration| migration.version < 202612010002)
                .cloned()
                .collect(),
        ),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    prior.run(storage.pool()).await.unwrap();
    let store = DatabaseSessionStore::new(storage.clone()).await.unwrap();
    let record = crate::test_support::test_session_record("preserved-session");
    store.insert_session_record(&record).await.unwrap();
    sqlx::query(
        "UPDATE sessions SET worktree_binding_json='{}' WHERE session_key='preserved-session'",
    )
    .execute(storage.pool())
    .await
    .unwrap();
    run_migrations(storage.pool(), &test_migrations_dir())
        .await
        .unwrap();
    let columns = sqlx::query("PRAGMA table_info(sessions)")
        .fetch_all(storage.pool())
        .await
        .unwrap();
    assert!(!columns
        .iter()
        .any(|row| row.get::<String, _>("name") == "worktree_binding_json"));
    assert_eq!(
        store.get_session_record(&record.id).await.unwrap(),
        Some(record)
    );
}
