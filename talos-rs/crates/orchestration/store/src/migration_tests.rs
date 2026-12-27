use sha2::{Digest, Sha256};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::SqlitePool;
use std::collections::BTreeSet;
use std::path::Path;
use talos_error::ErrorCode;

use super::{run_migrations, test_migrations_dir};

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
        "agent_teams",
        "agent_work",
        "artifacts",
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
    let latest = super::max_embedded_version();
    assert_eq!(user_version, latest);

    let ledger: Vec<(i64, bool)> =
        sqlx::query_as("SELECT version, success FROM _sqlx_migrations ORDER BY version")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(ledger, (1..=latest).map(|v| (v, true)).collect::<Vec<_>>());

    pool.close().await;
    let hash_after_first = sha256_file(&db_path);

    let pool = open_raw_pool(&db_path, false).await;
    run_migrations(&pool, &test_migrations_dir()).await.unwrap();
    let ledger_after_second: Vec<(i64, bool)> =
        sqlx::query_as("SELECT version, success FROM _sqlx_migrations ORDER BY version")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(ledger_after_second, ledger);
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
async fn run_migrations_validates_checksums_and_applies_pending_migrations() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("migrated.sqlite");
    let mig_dir = dir.path().join("migrations");
    std::fs::create_dir_all(&mig_dir).unwrap();
    std::fs::write(
        mig_dir.join("0001_initial.sql"),
        "PRAGMA user_version = 1;\nCREATE TABLE sessions (id TEXT PRIMARY KEY);\n",
    )
    .unwrap();

    let pool = open_raw_pool(&db_path, true).await;
    run_migrations(&pool, &mig_dir).await.unwrap();

    // Add a pending 0002 migration -> must be applied (not short-circuited on version = 1).
    std::fs::write(
        mig_dir.join("0002_second.sql"),
        "PRAGMA user_version = 2;\nCREATE TABLE second_table (id TEXT PRIMARY KEY);\n",
    )
    .unwrap();
    run_migrations(&pool, &mig_dir).await.unwrap();
    let has_second: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'second_table')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(has_second);

    // Tamper with 0001 checksum -> SQLx must reject with checksum mismatch.
    std::fs::write(
        mig_dir.join("0001_initial.sql"),
        "PRAGMA user_version = 1;\nCREATE TABLE sessions (id TEXT PRIMARY KEY, extra TEXT);\n",
    )
    .unwrap();
    assert!(run_migrations(&pool, &mig_dir).await.is_err());
    pool.close().await;
}

#[tokio::test]
async fn existing_fixed_conversations_and_execution_only_children_upgrade_together() {
    let dir = tempfile::tempdir().unwrap();
    let pool = open_raw_pool(&dir.path().join("talos.db"), true).await;
    let migrations = test_migrations_dir();
    let original = migrations.join("0001_init.sql");
    std::fs::copy(&original, dir.path().join("0001_init.sql")).unwrap();
    run_migrations(&pool, dir.path()).await.unwrap();
    sqlx::raw_sql(
        "INSERT INTO agents(agent_id,conversation_session_id,retired) VALUES('linus','home',1);
         INSERT INTO sessions(session_key,provider_kind,binding_json)
            VALUES('home','kernel','{}'),('child','kernel','{}'),('home-2','kernel',NULL);
         INSERT INTO child_sessions VALUES('child','home','/child','kernel','u','w','{}',NULL,1,1);",
    ).execute(&pool).await.unwrap();
    run_migrations(&pool, &migrations).await.unwrap();
    let rows: Vec<(String, String, Option<String>)> = sqlx::query_as(
        "SELECT session_key,kind,json_extract(binding_json,'$.session_kind') FROM sessions ORDER BY session_key",
    ).fetch_all(&pool).await.unwrap();
    assert_eq!(
        rows,
        vec![
            ("child".into(), "primary".into(), Some("primary".into())),
            ("home".into(), "primary".into(), Some("primary".into())),
            ("home-2".into(), "standard".into(), None),
        ]
    );
}

#[tokio::test]
async fn artifact_database_upgrade_preserves_primary_outputs_across_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("talos.db");
    let pool = open_raw_pool(&path, true).await;
    let migrations = test_migrations_dir();
    for file in ["0001_init.sql", "0002_session_artifacts.sql"] {
        std::fs::copy(migrations.join(file), dir.path().join(file)).unwrap();
    }
    run_migrations(&pool, dir.path()).await.unwrap();
    sqlx::raw_sql(
        "INSERT INTO agents(agent_id,user_id,conversation_session_id) VALUES('a','u','home');
         INSERT INTO sessions(session_key,user_id,provider_kind) VALUES('home','u','pi');
         INSERT INTO artifacts(artifact_id,owner_user_id,session_id,generation,agent_id)
             VALUES('doc','u','home',0,'a');
         INSERT INTO artifact_revisions(artifact_id,revision,owner_user_id,file_id,created_at)
             VALUES('doc',1,'u','file',1);
         INSERT INTO artifact_outputs VALUES('u','home',0,1);",
    )
    .execute(&pool)
    .await
    .unwrap();
    super::run_embedded_migrations(&pool).await.unwrap();
    pool.close().await;

    let pool = open_raw_pool(&path, false).await;
    run_migrations(&pool, &migrations).await.unwrap();
    let outputs: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT s.kind, r.artifact_id, r.file_id FROM sessions s
         JOIN artifact_outputs o ON o.session_id=s.session_key AND o.generation=s.generation
         JOIN artifact_revisions r USING(publication)",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        outputs,
        vec![("primary".into(), "doc".into(), "file".into())]
    );
}
