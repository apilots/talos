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
    assert!(WorkerExecutionStore::open_existing(&path)
        .await
        .unwrap()
        .is_none());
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
async fn join_rejects_unknown_schema_without_modifying_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("talos.db");
    let owner = WorkerExecutionStore::open(&path).await.unwrap();
    sqlx::query("PRAGMA user_version=99")
        .execute(&owner.pool)
        .await
        .unwrap();
    assert!(WorkerExecutionStore::open_current(&path).await.is_err());
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&owner.pool)
        .await
        .unwrap();
    assert_eq!(version, 99);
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
