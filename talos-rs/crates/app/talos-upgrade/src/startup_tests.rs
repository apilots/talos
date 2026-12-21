use std::fs;

use talos_config::{Config, TalosPaths, WorkspaceDefinition, DEFAULT_WORKSPACE_ID};

use super::*;

#[tokio::test]
async fn startup_runs_versioned_product_tasks_in_real_migration_order() {
    let temp = tempfile::tempdir().expect("temp Talos home");
    let paths = TalosPaths::from_home(temp.path().to_path_buf());
    let config = Config::default()
        .with_runtime_paths(paths.clone())
        .with_workspace_definition(WorkspaceDefinition::new(
            DEFAULT_WORKSPACE_ID,
            "workspace-talos",
        ));
    let legacy_user = paths
        .legacy_workspace_dir_for_agent(&config.agent.name)
        .join("users/alice");
    fs::create_dir_all(legacy_user.join("memory")).unwrap();
    fs::write(
        legacy_user.join("memory/2026-07-17.md"),
        "## Legacy memory\n\nUser-authored body.\n",
    )
    .unwrap();
    let migrations =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite");
    let storage = Arc::new(
        SqliteStorage::new("sqlite::memory:")
            .await
            .expect("connect sqlite"),
    );

    let error = run_startup_upgrades_for_version(
        StartupUpgradeParams {
            product: crate::LocalProduct::Desktop,
            config: &config,
            storage: &storage,
            database_migration_dir: &migrations,
        },
        "0.1.7",
    )
    .await
    .expect_err("0.1.7 must not expose the new layout before its task runs");
    assert!(error.is_code(talos_error::ErrorCode::InvalidRequest));
    let converted_legacy = fs::read_to_string(legacy_user.join("memory/2026-07-17.md"))
        .expect("read Dream Memory converted by 0.1.7 task");
    assert!(converted_legacy.contains("talos:dream-memory"));
    assert!(!paths.workspace_prefix().join("alice").exists());

    let report = run_startup_upgrades_for_version(
        StartupUpgradeParams {
            product: crate::LocalProduct::Desktop,
            config: &config,
            storage: &storage,
            database_migration_dir: &migrations,
        },
        "0.1.8-SNAPSHOT",
    )
    .await
    .expect("complete 0.1.8 workspace upgrade during development");

    assert_eq!(
        (
            report.database.applied_versions,
            report.product.previous_version,
            report.product.current_version,
            report.product.applied,
            report.product.skipped,
        ),
        (
            Vec::<i64>::new(),
            "0.1.7".to_string(),
            "0.1.8-SNAPSHOT".to_string(),
            vec!["202608290001_workspace_layout_v1".to_string(),],
            vec!["202608290002_dream_memory_okf".to_string()],
        )
    );
    let converted = fs::read_to_string(report.workspace_prefix.join("alice/memory/2026-07-17.md"))
        .expect("read migrated Dream Memory");
    assert!(converted.contains("talos:dream-memory"));
    assert!(!paths
        .legacy_workspace_dir_for_agent(&config.agent.name)
        .join("users")
        .exists());
}

#[tokio::test]
async fn desktop_upgrade_preserves_local_files_for_embedded_worker() {
    use talos_agent_store::file::{DatabaseFileStore, FileOwnerKey, FileStore};
    use talos_config::{FileStorageBackendConfig, FsFileStorageConfig};

    let temp = tempfile::tempdir().unwrap();
    let paths = TalosPaths::from_home(temp.path().to_path_buf());
    let root = paths.data_dir.join("files");
    let mut config = Config::default()
        .with_runtime_paths(paths)
        .with_workspace_definition(WorkspaceDefinition::new(
            DEFAULT_WORKSPACE_ID,
            "workspace-talos",
        ));
    config.storage.files.backends.insert(
        "local".into(),
        FileStorageBackendConfig::Fs(FsFileStorageConfig { root: root.clone() }),
    );
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("legacy.txt"), b"history").unwrap();
    let storage = Arc::new(SqliteStorage::new("sqlite::memory:").await.unwrap());
    let migrations =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite");
    let all = sqlx::migrate::Migrator::new(migrations.clone())
        .await
        .unwrap();
    // Start before storage_peer_id existed, when every file was local.
    let prior = sqlx::migrate::Migrator {
        migrations: std::borrow::Cow::Owned(
            all.iter()
                .filter(|entry| entry.version < 202610120002)
                .cloned()
                .collect(),
        ),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    prior.run(storage.pool()).await.unwrap();
    sqlx::query(
        "INSERT INTO files(file_id, owner_user_id, storage_id, object_key, original_filename,
         mime_type, size_bytes, status, metadata_json, created_at, updated_at)
         VALUES ('old', 'alice', 'local', 'legacy.txt', 'notes.txt', 'text/plain', 7, 'ready', '{}', 1, 1)",
    ).execute(storage.pool()).await.unwrap();

    run_startup_upgrades(StartupUpgradeParams {
        product: LocalProduct::Desktop,
        config: &config,
        storage: &storage,
        database_migration_dir: &migrations,
    })
    .await
    .unwrap();

    // Embedded FileService opens this same product catalog after startup.
    let record = DatabaseFileStore::new(&storage)
        .get_file_for_owner(&FileOwnerKey {
            file_id: "old".into(),
            owner_user_id: "alice".into(),
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(record.storage_id, "local");
    assert_eq!(record.object_key, "legacy.txt");
    let FileStorageBackendConfig::Fs(backend) = &config.storage.files.backends[&record.storage_id]
    else {
        panic!("expected filesystem backend");
    };
    assert_eq!(
        fs::read(backend.root.join(record.object_key)).unwrap(),
        b"history"
    );
}

#[tokio::test]
async fn server_startup_without_embedded_worker_retires_empty_file_catalog() {
    let temp = tempfile::tempdir().unwrap();
    let paths = TalosPaths::from_home(temp.path().to_path_buf());
    let mut config = Config::default()
        .with_runtime_paths(paths)
        .with_workspace_definition(WorkspaceDefinition::new(
            DEFAULT_WORKSPACE_ID,
            "workspace-talos",
        ));
    config.agent_node.embedded_worker = false;
    let storage = Arc::new(SqliteStorage::new("sqlite::memory:").await.unwrap());
    let migrations =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite");
    for enabled in [false, false, true, false] {
        config.agent_node.embedded_worker = enabled;
        run_startup_upgrades(StartupUpgradeParams {
            product: LocalProduct::Server,
            config: &config,
            storage: &storage,
            database_migration_dir: &migrations,
        })
        .await
        .unwrap();
        let tables: Vec<String> = sqlx::query_scalar(
            "SELECT name FROM sqlite_master WHERE type='table' AND name NOT IN ('sqlite_sequence','_sqlx_migrations') ORDER BY name",
        ).fetch_all(storage.pool()).await.unwrap();
        let mut expected = vec![
            "agent_bindings",
            "agent_nodes",
            "managed_workers",
            "management_host_identity",
            "projects",
            "sessions",
        ];
        if enabled {
            expected.extend(["files", "file_tags"]);
            expected.sort_unstable();
        }
        assert_eq!(tables, expected);
    }
}

#[tokio::test]
async fn shared_home_preserves_worker_facts_in_either_startup_order() {
    let migrations =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite");
    for worker_first in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let paths = TalosPaths::from_home(temp.path().to_owned());
        fs::create_dir_all(&paths.data_dir).unwrap();
        let path = &paths.sqlite_db;
        let storage = SqliteStorage::new(path.to_str().unwrap()).await.unwrap();
        if !worker_first {
            talos_store::migration::run_migrations(storage.pool(), &migrations)
                .await
                .unwrap();
        }
        prepare_execution_database(path).await.unwrap();
        sqlx::raw_sql(
            "INSERT INTO files VALUES('remote','owner',NULL,NULL,NULL,'peer',
            'photo','image/png',9,'ready','{}',1,1);
            INSERT INTO file_tags VALUES('remote','retained');",
        )
        .execute(storage.pool())
        .await
        .unwrap();
        sqlx::query("INSERT INTO execution_sessions(session_id,binding_json) VALUES('local','{}')")
            .execute(storage.pool())
            .await
            .unwrap();
        talos_store::migration::run_migrations(storage.pool(), &migrations)
            .await
            .unwrap();
        prepare_execution_database(path).await.unwrap();
        let counts: (i64, i64) = sqlx::query_as(
            "SELECT (SELECT COUNT(*) FROM sessions), (SELECT COUNT(*) FROM execution_sessions)",
        )
        .fetch_one(storage.pool())
        .await
        .unwrap();
        assert_eq!(counts, (0, 1));
        let remote: (String, String) =
            sqlx::query_as("SELECT storage_peer_id,tag FROM files JOIN file_tags USING(file_id)")
                .fetch_one(storage.pool())
                .await
                .unwrap();
        assert_eq!(remote, ("peer".into(), "retained".into()));
        assert!(!paths.data_dir.join("worker/execution.sqlite").exists());
    }
}
