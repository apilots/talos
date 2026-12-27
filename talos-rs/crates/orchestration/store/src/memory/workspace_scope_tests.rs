use sqlx::Row;

use super::super::store::SQLITE_MIGRATOR;

#[tokio::test]
async fn memory_index_preserves_workspace_scope_across_lifecycle_migration() {
    assert_eq!(
        SQLITE_MIGRATOR
            .iter()
            .map(|m| m.version)
            .collect::<Vec<_>>(),
        [1, 2, 3]
    );

    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("memory index");

    SQLITE_MIGRATOR
        .run(&pool)
        .await
        .expect("memory init migration");

    let columns = sqlx::query("PRAGMA table_info(memory_sources)")
        .fetch_all(&pool)
        .await
        .expect("memory source columns")
        .into_iter()
        .map(|row| row.get::<String, _>("name"))
        .collect::<Vec<_>>();
    assert_eq!(
        columns,
        vec![
            "workspace_id",
            "user_id",
            "workspace_root",
            "source_path",
            "fingerprint",
        ]
    );
}
