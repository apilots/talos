use super::*;

#[tokio::test]
async fn join_never_creates_the_directory_database_or_ledger() {
    let dir = tempfile::tempdir().unwrap();
    for path in [
        dir.path().join("execution.sqlite"),
        dir.path().join("absent/execution.sqlite"),
    ] {
        assert!(WorkerExecutionStore::open_current(&path).await.is_err());
    }
    assert_eq!(dir.path().read_dir().unwrap().count(), 0);

    let path = dir.path().join("execution.sqlite");
    let pool = connect(connection_options(&path).create_if_missing(true))
        .await
        .unwrap();
    sqlx::query("CREATE TABLE unrelated(id INTEGER)")
        .execute(&pool)
        .await
        .unwrap();
    assert!(WorkerExecutionStore::open_current(&path).await.is_err());
    let tables: Vec<String> =
        sqlx::query_scalar("SELECT name FROM sqlite_master WHERE type='table'")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(tables, ["unrelated"]);
    let mode: String = sqlx::query_scalar("PRAGMA journal_mode")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(mode, "delete");
}

#[tokio::test]
async fn join_rejects_inexact_ledgers_without_changing_them() {
    for (mutation, reason, valid_prefix) in [
        ("INSERT INTO _sqlx_migrations(version,description,success,checksum,execution_time) VALUES(9999,'future',1,x'00',0)", "unknown", false),
        ("UPDATE _sqlx_migrations SET success=0 WHERE version=2", "dirty", false),
        ("DELETE FROM _sqlx_migrations WHERE version=3", "missing", false),
        ("DELETE FROM _sqlx_migrations WHERE version=(SELECT MAX(version) FROM _sqlx_migrations)", "missing", true),
        ("UPDATE _sqlx_migrations SET checksum=x'00' WHERE version=1", "checksum mismatch", false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("execution.sqlite");
        let owner = WorkerExecutionStore::open(&path).await.unwrap();
        sqlx::query(mutation).execute(&owner.pool).await.unwrap();
        let ledger = || sqlx::query_as::<_, (i64,i64,Vec<u8>)>("SELECT version,success,checksum FROM _sqlx_migrations ORDER BY version").fetch_all(&owner.pool);
        let damaged = ledger().await.unwrap();
        let error = WorkerExecutionStore::open_current(&path).await.err().expect("join must fail closed");
        assert!(error.is_code(ErrorCode::InvalidRequest) && error.to_string().contains(reason), "{error}");
        let preflight = WorkerExecutionStore::verify_upgrade_source(&path).await;
        // Only a truncated tail is a valid older prefix. A gap in the middle,
        // dirty row, changed checksum or future migration cannot be upgraded.
        assert_eq!(preflight.is_ok(), valid_prefix);
        assert_eq!(ledger().await.unwrap(), damaged);
    }
}

#[tokio::test]
async fn shared_join_is_writable_but_cannot_recover_another_writers_log() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("execution.sqlite");
    let owner = WorkerExecutionStore::open(&path).await.unwrap();
    let ranges = owner
        .turn_log
        .append("unpublished", 0, 0, &[b"42".to_vec()])
        .unwrap();
    let joined = WorkerExecutionStore::open_current(&path).await.unwrap();
    assert!(joined
        .recover_turn_logs()
        .await
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
    assert_eq!(
        owner
            .turn_log
            .read::<u32>("unpublished", 0, &ranges)
            .unwrap(),
        [42]
    );
    admit(&joined).await;
    drop(joined);
    owner.recover_turn_logs().await.unwrap();
    assert!(owner
        .turn_log
        .read::<u32>("unpublished", 0, &ranges)
        .is_err());
    assert!(owner.execution_state(&session()).await.unwrap().is_some());
}

#[tokio::test]
async fn only_maintenance_adds_reservations_to_an_existing_turn_log_store() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("execution.sqlite");
    let pool = connect(connection_options(&path).create_if_missing(true))
        .await
        .unwrap();
    let previous = sqlx::migrate::Migrator {
        migrations: std::borrow::Cow::Owned(
            MIGRATOR
                .iter()
                .filter(|m| m.version <= TURN_LOG_SCHEMA_VERSION)
                .cloned()
                .collect(),
        ),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    previous.run(&pool).await.unwrap();
    let binding = session();
    sqlx::query("INSERT INTO sessions(session_id, binding_json) VALUES (?, ?)")
        .bind(&binding.session_id)
        .bind(encode(&binding).unwrap())
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;

    assert!(WorkerExecutionStore::open_current(&path).await.is_err());
    let owner = WorkerExecutionStore::open(&path).await.unwrap();
    let joined = WorkerExecutionStore::open_current(&path).await.unwrap();
    assert_eq!(
        joined
            .caller_session_info(&binding.session_id)
            .await
            .unwrap()
            .unwrap()
            .binding,
        binding
    );
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM session_deliveries")
        .fetch_one(&owner.pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
}
