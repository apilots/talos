use sha2::{Digest, Sha256};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::{Row, SqlitePool};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;
use talos_error::ErrorCode;

use super::{configure_local_file_catalog, run_migrations, test_migrations_dir};
use crate::sqlite_helpers::empty_in_memory_sqlite;

async fn table_columns(pool: &SqlitePool, table: &str) -> BTreeSet<String> {
    sqlx::query(&format!("PRAGMA table_info({table})"))
        .fetch_all(pool)
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.get::<String, _>("name"))
        .collect()
}

async fn open_raw_pool(path: &Path, create_if_missing: bool) -> SqlitePool {
    SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(
            SqliteConnectOptions::new()
                .filename(path)
                .create_if_missing(create_if_missing),
        )
        .await
        .unwrap()
}

fn sha256_file(path: &Path) -> [u8; 32] {
    let bytes = std::fs::read(path).unwrap();
    Sha256::digest(&bytes).into()
}

#[tokio::test]
async fn fresh_database_applies_init_migration_and_is_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("talos.sqlite");
    let pool = open_raw_pool(&db_path, true).await;

    run_migrations(&pool, &test_migrations_dir()).await.unwrap();

    let tables: BTreeSet<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT GLOB 'sqlite_*'",
    )
    .fetch_all(&pool)
    .await
    .unwrap()
    .into_iter()
    .collect();
    for expected in [
        "_sqlx_migrations",
        "agents",
        "agent_nodes",
        "execution_events",
        "file_tags",
        "files",
        "management_host_identity",
        "projects",
        "sessions",
        "timeline",
        "turn_usage",
    ] {
        assert!(tables.contains(expected), "missing table {expected}");
    }
    let user_version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(user_version, 1);

    let ledger: Vec<(i64, bool)> =
        sqlx::query_as("SELECT version, success FROM _sqlx_migrations ORDER BY version")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(ledger, vec![(1, true)]);

    pool.close().await;
    let hash_after_first = sha256_file(&db_path);

    let pool = open_raw_pool(&db_path, false).await;
    run_migrations(&pool, &test_migrations_dir()).await.unwrap();
    let ledger_after_second: Vec<(i64, bool)> =
        sqlx::query_as("SELECT version, success FROM _sqlx_migrations ORDER BY version")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(ledger_after_second, vec![(1, true)]);
    pool.close().await;

    assert_eq!(sha256_file(&db_path), hash_after_first);
}

#[tokio::test]
async fn legacy_tables_are_rejected_without_touching_disk_bytes() {
    let legacy_tables = [
        "execution_sessions",
        "session_display",
        "project_details",
        "agent_presentation",
        "agent_bindings",
        "agent_events",
        "worker_event_projection",
        "managed_workers",
        "pending_handoffs",
        "handoff_receipts",
        "users",
        "user_tokens",
        "bindings",
        "sync_identity",
        "sync_bindings",
        "sync_account_preferences",
    ];
    let dir = tempfile::tempdir().unwrap();

    for table in legacy_tables {
        let db_path = dir.path().join(format!("legacy_{table}.sqlite"));
        let pool = open_raw_pool(&db_path, true).await;
        sqlx::query(&format!("CREATE TABLE {table} (id INTEGER PRIMARY KEY)"))
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;

        let before_hash = sha256_file(&db_path);

        let pool = open_raw_pool(&db_path, false).await;
        let error = run_migrations(&pool, &test_migrations_dir())
            .await
            .expect_err(&format!("legacy table {table} must be rejected"));
        assert!(
            error.is_code(ErrorCode::Conflict),
            "expected Conflict for {table}, got {error:?}"
        );
        assert!(error
            .to_string()
            .contains("Incompatible legacy Talos database detected."));
        pool.close().await;

        let after_hash = sha256_file(&db_path);
        assert_eq!(
            before_hash, after_hash,
            "legacy database file with {table} was modified on disk"
        );
    }
}

#[tokio::test]
async fn legacy_sqlx_migrations_ledger_is_rejected_without_touching_disk_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("legacy_ledger.sqlite");
    let pool = open_raw_pool(&db_path, true).await;
    sqlx::raw_sql(
        "CREATE TABLE _sqlx_migrations (
            version BIGINT PRIMARY KEY,
            description TEXT NOT NULL,
            installed_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
            success BOOLEAN NOT NULL,
            checksum BLOB NOT NULL,
            execution_time BIGINT NOT NULL
        );
        INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time)
        VALUES (202612200001, 'worker_ownership', 1, X'00', 1);",
    )
    .execute(&pool)
    .await
    .unwrap();
    pool.close().await;

    let before_hash = sha256_file(&db_path);

    let pool = open_raw_pool(&db_path, false).await;
    let error = run_migrations(&pool, &test_migrations_dir())
        .await
        .expect_err("legacy _sqlx_migrations version must be rejected");
    assert!(
        error.is_code(ErrorCode::Conflict),
        "expected Conflict, got {error:?}"
    );
    assert!(error
        .to_string()
        .contains("Incompatible legacy Talos database detected."));
    pool.close().await;

    let after_hash = sha256_file(&db_path);
    assert_eq!(
        before_hash, after_hash,
        "legacy database file with _sqlx_migrations was modified on disk"
    );
}

#[tokio::test]
async fn local_file_catalog_tracks_execution_capability_without_losing_records() {
    use crate::project::{ProjectStore, StorageProjectStore};

    let storage = empty_in_memory_sqlite().await.unwrap();
    let pool = storage.pool();
    run_migrations(pool, &test_migrations_dir()).await.unwrap();
    for _ in 0..2 {
        configure_local_file_catalog(pool, false).await.unwrap();
        assert!(table_columns(pool, "files").await.is_empty());
        assert!(table_columns(pool, "file_tags").await.is_empty());
    }
    let projects = StorageProjectStore::new(Arc::new(storage.clone()))
        .await
        .unwrap();
    projects
        .reserve_project("remote", "owner", "node")
        .await
        .unwrap();
    projects.begin_retirement("remote").await.unwrap();
    projects.delete_project("remote").await.unwrap();

    configure_local_file_catalog(pool, true).await.unwrap();
    sqlx::raw_sql("INSERT INTO files(file_id,owner_user_id,storage_id,object_key,original_filename,status,metadata_json,created_at,updated_at) VALUES ('file','owner','local','object','name','uploading','{}',1,1);
        INSERT INTO file_tags(file_id,tag) VALUES ('file','tag');")
        .execute(pool).await.unwrap();
    for enabled in [false, true] {
        configure_local_file_catalog(pool, enabled).await.unwrap();
        let file: (String, String) =
            sqlx::query_as("SELECT object_key,tag FROM files JOIN file_tags USING(file_id)")
                .fetch_one(pool)
                .await
                .unwrap();
        assert_eq!(file, ("object".into(), "tag".into()));
    }
}
