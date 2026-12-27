use std::fs;
use std::path::Path;

use sha2::{Digest, Sha256};
use sqlx::{
    sqlite::{SqliteConnectOptions, SqliteJournalMode},
    Connection, SqliteConnection,
};
use talos_config::{Config, TalosPaths, WorkspaceDefinition, DEFAULT_WORKSPACE_ID};
use talos_error::ErrorCode;

use super::*;

fn migrations_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite")
}

fn test_config(paths: TalosPaths) -> Config {
    Config::default()
        .with_runtime_paths(paths)
        .with_workspace_definition(WorkspaceDefinition::new(
            DEFAULT_WORKSPACE_ID,
            "workspace-talos",
        ))
}

fn sha256_file(path: &Path) -> [u8; 32] {
    let bytes = fs::read(path).expect("read file for sha256");
    Sha256::digest(&bytes).into()
}

#[tokio::test]
async fn fresh_startup_initializes_cleanly_and_is_idempotent_in_either_order() {
    let migrations = migrations_dir();
    let latest = talos_store::migration::max_embedded_version();
    let expected_versions: Vec<_> = (1..=latest).collect();

    for worker_first in [false, true] {
        let temp = tempfile::tempdir().expect("temp Talos home");
        let paths = TalosPaths::from_home(temp.path().to_path_buf());
        fs::create_dir_all(&paths.data_dir).expect("create data dir");
        let config = test_config(paths.clone());

        if worker_first {
            prepare_execution_database(&paths.sqlite_db)
                .await
                .expect("worker-first prepare_execution_database");
        }

        let storage = Arc::new(
            SqliteStorage::new(paths.sqlite_db.to_str().expect("utf8 db path"))
                .await
                .expect("connect sqlite storage"),
        );

        let first = run_startup_upgrades(StartupUpgradeParams {
            product: LocalProduct::Desktop,
            config: &config,
            storage: &storage,
            database_migration_dir: &migrations,
        })
        .await
        .expect("initial run_startup_upgrades");

        if worker_first {
            assert!(first.database.applied_versions.is_empty());
        } else {
            assert_eq!(first.database.applied_versions, expected_versions);
        }
        assert_eq!(first.database.total_applied_count, expected_versions.len());
        assert!(first.product.fresh_install);
        assert_eq!(first.workspace_prefix, paths.workspace_prefix());
        assert!(first.workspace_prefix.join("anonymous").is_dir());

        if !worker_first {
            prepare_execution_database(&paths.sqlite_db)
                .await
                .expect("product-first prepare_execution_database");
        }

        // Verify idempotency on restart.
        let second = run_startup_upgrades(StartupUpgradeParams {
            product: LocalProduct::Desktop,
            config: &config,
            storage: &storage,
            database_migration_dir: &migrations,
        })
        .await
        .expect("idempotent run_startup_upgrades");

        assert!(second.database.applied_versions.is_empty());
        assert_eq!(second.database.total_applied_count, expected_versions.len());
        assert!(!second.product.fresh_install);

        prepare_execution_database(&paths.sqlite_db)
            .await
            .expect("idempotent prepare_execution_database");

        let user_version: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(storage.pool())
            .await
            .expect("read user_version");
        assert_eq!(user_version, latest);

        let table_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master
             WHERE type = 'table'
               AND name IN ('sessions', 'projects', 'agents', 'files', 'file_tags', 'execution_events', 'timeline', 'artifacts', 'swarm_tasks', 'swarm_assignments', 'swarm_board_posts')",
        )
        .fetch_one(storage.pool())
        .await
        .expect("inspect initialized tables");
        assert_eq!(table_count, 11);
        assert!(!paths.data_dir.join("worker/execution.sqlite").exists());
    }
}

#[tokio::test]
async fn legacy_worker_execution_sqlite_is_rejected_without_modifying_bytes() {
    let migrations = migrations_dir();
    let temp = tempfile::tempdir().expect("temp Talos home");
    let paths = TalosPaths::from_home(temp.path().to_path_buf());
    let config = test_config(paths.clone());

    let legacy_db = paths.data_dir.join("worker/execution.sqlite");
    fs::create_dir_all(legacy_db.parent().expect("legacy parent")).expect("create worker dir");
    let mut conn = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(&legacy_db)
            .create_if_missing(true),
    )
    .await
    .expect("create legacy execution.sqlite");
    sqlx::raw_sql("CREATE TABLE sessions (session_id TEXT PRIMARY KEY); INSERT INTO sessions VALUES ('kept');")
        .execute(&mut conn)
        .await
        .expect("populate legacy execution.sqlite");
    conn.close().await.expect("close legacy execution.sqlite");

    let before_hash = sha256_file(&legacy_db);

    let worker_err = prepare_execution_database(&paths.sqlite_db)
        .await
        .expect_err("legacy execution.sqlite must fail closed");
    assert!(worker_err.is_code(ErrorCode::Conflict));
    assert!(!paths.sqlite_db.exists());
    assert_eq!(sha256_file(&legacy_db), before_hash);

    let storage = Arc::new(
        SqliteStorage::new("sqlite::memory:")
            .await
            .expect("connect memory storage"),
    );
    let startup_err = run_startup_upgrades(StartupUpgradeParams {
        product: LocalProduct::Desktop,
        config: &config,
        storage: &storage,
        database_migration_dir: &migrations,
    })
    .await
    .expect_err("run_startup_upgrades must reject legacy worker/execution.sqlite");
    assert!(startup_err.is_code(ErrorCode::Conflict));
    assert_eq!(sha256_file(&legacy_db), before_hash);
    assert!(!paths.talos_home.join("upgrades/state.json").exists());
    assert!(!paths.workspace_prefix().exists());
}

#[tokio::test]
async fn legacy_talos_db_is_rejected_with_conflict_and_bit_for_bit_unchanged() {
    let migrations = migrations_dir();
    let cases = [
        (
            "execution_sessions",
            "CREATE TABLE execution_sessions (session_id TEXT PRIMARY KEY);
             INSERT INTO execution_sessions VALUES ('legacy');",
        ),
        (
            "session_display",
            "CREATE TABLE session_display (session_id TEXT PRIMARY KEY);
             INSERT INTO session_display VALUES ('legacy');",
        ),
        (
            "project_details",
            "CREATE TABLE project_details (project_id TEXT PRIMARY KEY);
             INSERT INTO project_details VALUES ('legacy');",
        ),
        (
            "agent_presentation",
            "CREATE TABLE agent_presentation (user_id TEXT NOT NULL, agent_id TEXT NOT NULL);
             INSERT INTO agent_presentation VALUES ('u', 'a');",
        ),
        (
            "agent_bindings",
            "CREATE TABLE agent_bindings (node_id TEXT NOT NULL, agent_id TEXT NOT NULL);
             INSERT INTO agent_bindings VALUES ('embedded', 'a');",
        ),
        (
            "agent_events",
            "CREATE TABLE agent_events (session_id TEXT NOT NULL, event_json TEXT NOT NULL);
             INSERT INTO agent_events VALUES ('legacy', '{}');",
        ),
        (
            "managed_workers",
            "CREATE TABLE managed_workers (instance_id TEXT PRIMARY KEY NOT NULL);
             INSERT INTO managed_workers VALUES ('legacy');",
        ),
        (
            "legacy_sessions_agent_id",
            "PRAGMA user_version = 1;
             CREATE TABLE sessions (session_key TEXT PRIMARY KEY, agent_id TEXT NOT NULL);
             INSERT INTO sessions VALUES ('legacy-s', 'default');",
        ),
        (
            "legacy_sessions_target_kind",
            "PRAGMA user_version = 1;
             CREATE TABLE sessions (session_key TEXT PRIMARY KEY, target_kind TEXT NOT NULL, target_id TEXT NOT NULL);
             INSERT INTO sessions VALUES ('legacy-s', 'provider', 'kernel');",
        ),
        (
            "old_sqlx_migrations",
            "CREATE TABLE _sqlx_migrations (
                 version BIGINT PRIMARY KEY,
                 description TEXT NOT NULL,
                 installed_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
                 success BOOLEAN NOT NULL,
                 checksum BLOB NOT NULL,
                 execution_time BIGINT NOT NULL
             );
             INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time)
             VALUES (202612200001, 'worker ownership', TRUE, X'deadbeef', 1);",
        ),
    ];

    for (label, sql) in cases {
        let temp = tempfile::tempdir().expect("temp Talos home");
        let paths = TalosPaths::from_home(temp.path().to_path_buf());
        fs::create_dir_all(&paths.data_dir).expect("create data dir");
        let config = test_config(paths.clone());

        let mut conn = SqliteConnection::connect_with(
            &SqliteConnectOptions::new()
                .filename(&paths.sqlite_db)
                .create_if_missing(true)
                .journal_mode(SqliteJournalMode::Wal),
        )
        .await
        .unwrap_or_else(|e| panic!("create legacy talos.db for {label}: {e}"));
        sqlx::raw_sql(sql)
            .execute(&mut conn)
            .await
            .unwrap_or_else(|e| panic!("seed legacy talos.db for {label}: {e}"));
        conn.close().await.expect("close legacy talos.db");

        let before_hash = sha256_file(&paths.sqlite_db);

        let worker_err = prepare_execution_database(&paths.sqlite_db)
            .await
            .expect_err("legacy talos.db must fail closed on worker startup");
        assert!(
            worker_err.is_code(ErrorCode::Conflict),
            "expected Conflict for {label}, got {worker_err:?}"
        );
        assert_eq!(
            sha256_file(&paths.sqlite_db),
            before_hash,
            "prepare_execution_database modified legacy talos.db bytes for {label}"
        );

        let storage = Arc::new(
            SqliteStorage::new(paths.sqlite_db.to_str().expect("utf8 db path"))
                .await
                .expect("connect legacy talos.db"),
        );
        let startup_err = run_startup_upgrades(StartupUpgradeParams {
            product: LocalProduct::Desktop,
            config: &config,
            storage: &storage,
            database_migration_dir: &migrations,
        })
        .await
        .expect_err("legacy talos.db must fail closed on product startup");
        storage.pool().close().await;
        assert!(
            startup_err.is_code(ErrorCode::Conflict),
            "expected Conflict for {label}, got {startup_err:?}"
        );
        assert_eq!(
            sha256_file(&paths.sqlite_db),
            before_hash,
            "run_startup_upgrades modified legacy talos.db bytes for {label}"
        );
        assert!(!paths.talos_home.join("upgrades/state.json").exists());
        assert!(!paths.workspace_prefix().exists());
    }
}

#[tokio::test]
async fn pre_wal_read_only_guard_rejects_delete_mode_legacy_db_without_sidecar_files() {
    let cases = [
        (
            "execution_sessions",
            "CREATE TABLE execution_sessions (session_id TEXT PRIMARY KEY);
             INSERT INTO execution_sessions VALUES ('legacy');",
        ),
        (
            "handoff_receipts",
            "CREATE TABLE handoff_receipts (receipt TEXT PRIMARY KEY, digest BLOB NOT NULL, owner TEXT NOT NULL, kind TEXT NOT NULL, resource_id TEXT NOT NULL);
             INSERT INTO handoff_receipts VALUES ('r1', X'00', 'alice', 'session', 's1');",
        ),
        (
            "old_sqlx_migrations",
            "CREATE TABLE _sqlx_migrations (
                 version BIGINT PRIMARY KEY,
                 description TEXT NOT NULL,
                 installed_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
                 success BOOLEAN NOT NULL,
                 checksum BLOB NOT NULL,
                 execution_time BIGINT NOT NULL
             );
             INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time)
             VALUES (202612200001, 'worker ownership', TRUE, X'deadbeef', 1);",
        ),
        (
            "bad_user_version",
            "PRAGMA user_version = 2;",
        ),
        (
            "legacy_sessions_agent_id",
            "PRAGMA user_version = 1;
             CREATE TABLE sessions (session_key TEXT PRIMARY KEY, agent_id TEXT NOT NULL);
             INSERT INTO sessions VALUES ('legacy-s', 'default');",
        ),
        (
            "legacy_sessions_target_kind",
            "PRAGMA user_version = 1;
             CREATE TABLE sessions (session_key TEXT PRIMARY KEY, target_kind TEXT NOT NULL, target_id TEXT NOT NULL);
             INSERT INTO sessions VALUES ('legacy-s', 'provider', 'kernel');",
        ),
    ];

    for (label, sql) in cases {
        let temp = tempfile::tempdir().expect("temp Talos home");
        let paths = TalosPaths::from_home(temp.path().to_path_buf());
        fs::create_dir_all(&paths.data_dir).expect("create data dir");
        let db_path = paths.data_dir.join("talos.db");

        let mut conn = SqliteConnection::connect_with(
            &SqliteConnectOptions::new()
                .filename(&db_path)
                .create_if_missing(true)
                .journal_mode(SqliteJournalMode::Delete),
        )
        .await
        .unwrap_or_else(|e| panic!("create DELETE-mode legacy talos.db for {label}: {e}"));
        sqlx::raw_sql(sql)
            .execute(&mut conn)
            .await
            .unwrap_or_else(|e| panic!("seed DELETE-mode legacy talos.db for {label}: {e}"));
        conn.close()
            .await
            .expect("close DELETE-mode legacy talos.db");

        let before_hash = sha256_file(&db_path);
        let wal_path = paths.data_dir.join("talos.db-wal");
        let shm_path = paths.data_dir.join("talos.db-shm");
        assert!(!wal_path.exists());
        assert!(!shm_path.exists());

        let err = inspect_legacy_database_read_only(&paths)
            .await
            .expect_err("read-only guard must reject DELETE-mode legacy talos.db");
        assert!(
            err.is_code(ErrorCode::Conflict),
            "expected Conflict for {label}, got {err:?}"
        );
        assert_eq!(
            sha256_file(&db_path),
            before_hash,
            "inspect_legacy_database_read_only modified legacy talos.db bytes for {label}"
        );
        assert!(
            !wal_path.exists(),
            "inspect_legacy_database_read_only created -wal file for {label}"
        );
        assert!(
            !shm_path.exists(),
            "inspect_legacy_database_read_only created -shm file for {label}"
        );
    }
}

#[tokio::test]
async fn inspect_legacy_database_read_only_rejects_unsupported_worker_version_system_info_byte_identically(
) {
    let temp = tempfile::tempdir().expect("temp Talos home");
    let paths = TalosPaths::from_home(temp.path().to_path_buf());
    fs::create_dir_all(&paths.data_dir).expect("create data dir");
    let db_path = paths.data_dir.join("talos.db");

    {
        let storage = talos_storage::SqliteStorage::new(db_path.to_str().unwrap())
            .await
            .unwrap();
        talos_store::migration::run_embedded_migrations(storage.pool())
            .await
            .unwrap();
        let legacy_json = serde_json::json!({
            "os": "linux",
            "osVersion": "24.04",
            "architecture": "x86_64",
            "hostname": "old-host",
            "cpuModel": null,
            "logicalCpuCount": 4,
            "memoryBytes": 1024,
            "boardModel": null,
            "networkInterfaces": [],
            "graphics": [],
            "workerVersion": "0.1.0"
        })
        .to_string();
        sqlx::query(
            "INSERT INTO agent_nodes (node_id, owner_user_id, display_name, status, created_at, updated_at, system_info)
             VALUES ('node-legacy', 'user-1', 'Old Node', 'enabled', 1, 1, ?)",
        )
        .bind(legacy_json)
        .execute(storage.pool())
        .await
        .unwrap();
        storage.pool().close().await;

        let conn = SqliteConnection::connect_with(
            &SqliteConnectOptions::new()
                .filename(&db_path)
                .journal_mode(SqliteJournalMode::Delete),
        )
        .await
        .unwrap();
        conn.close().await.unwrap();
    }

    let before_hash = sha256_file(&db_path);
    let wal_path = paths.data_dir.join("talos.db-wal");
    let shm_path = paths.data_dir.join("talos.db-shm");
    assert!(!wal_path.exists());
    assert!(!shm_path.exists());

    let err = inspect_legacy_database_read_only(&paths)
        .await
        .expect_err("read-only guard must reject legacy system_info snapshot");
    assert!(err.is_code(ErrorCode::Conflict));
    assert!(err.to_api_error().message.contains("system_info"));
    assert_eq!(sha256_file(&db_path), before_hash);
    assert!(!wal_path.exists());
    assert!(!shm_path.exists());
}

#[tokio::test]
async fn inspecting_checkpointed_product_preserves_the_closed_database_inventory() {
    let temp = tempfile::tempdir().unwrap();
    let paths = TalosPaths::from_home(temp.path().to_path_buf());
    prepare_execution_database(&paths.sqlite_db).await.unwrap();
    let inventory = || {
        fs::read_dir(&paths.data_dir)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                (entry.file_name(), sha256_file(&entry.path()))
            })
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let before = inventory();
    inspect_legacy_database_read_only(&paths).await.unwrap();
    assert_eq!(inventory(), before);
}

#[tokio::test]
async fn product_preflight_preserves_fresh_and_configured_homes() {
    let temp = tempfile::tempdir().unwrap();
    let paths = TalosPaths::from_home(temp.path().to_path_buf());
    inspect_product_home_read_only(&paths).await.unwrap();
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
    fs::create_dir(&paths.conf_dir).unwrap();
    fs::write(
        &paths.config_file,
        "connections:\n  base_url: https://private.example\n",
    )
    .unwrap();
    let before = sha256_file(&paths.config_file);
    inspect_product_home_read_only(&paths).await.unwrap();
    assert_eq!(sha256_file(&paths.config_file), before);
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
    assert_eq!(fs::read_dir(&paths.conf_dir).unwrap().count(), 1);
}
