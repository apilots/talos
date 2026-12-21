use super::*;
use talos_error::ErrorCode;
use talos_fs::{std_fs, FileSystem};

async fn legacy(target: &Path) -> std::path::PathBuf {
    let source = target.with_file_name("worker").join("execution.sqlite");
    std::fs::create_dir_all(source.parent().unwrap()).unwrap();
    let mut db = connection(&source).await;
    sqlx::migrate::Migrator::new(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("src/legacy_execution/sqlite"),
    )
    .await
    .unwrap()
    .run_direct(&mut db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO sessions(session_id,binding_json) VALUES('kept','{}')")
        .execute(&mut db)
        .await
        .unwrap();
    db.close().await.unwrap();
    source
}

async fn connection(path: &Path) -> SqliteConnection {
    SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal),
    )
    .await
    .unwrap()
}

async fn interrupted_import(target: &Path, source: &Path) {
    let mut db = connection(target).await;
    install(&mut db, Some(source)).await.unwrap();
    let phase: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&mut db)
        .await
        .unwrap();
    assert_eq!(phase, 2);
    db.close().await.unwrap();
    assert!(
        talos_agent_store::WorkerExecutionStore::open_current(target)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn fresh_and_current_databases_do_not_create_the_legacy_namespace() {
    let home = tempfile::tempdir().unwrap();
    let target = home.path().join("talos.db");
    for _ in 0..2 {
        prepare_execution_database(&target).await.unwrap();
        assert!(!home.path().join("worker").exists());
    }
}

#[tokio::test]
async fn committed_import_removes_only_retired_storage_and_leaves_jsonl_in_place() {
    let home = tempfile::tempdir().unwrap();
    let target = home.path().join("talos.db");
    let source = legacy(&target).await;
    let history = source.with_added_extension("history");
    std::fs::create_dir_all(&history).unwrap();
    std::fs::write(history.join("retained.jsonl"), "retained facts").unwrap();
    for name in [
        "startup.lock",
        "execution.lock",
        "execution.sqlite.worktrees.lock",
    ] {
        std::fs::write(source.with_file_name(name), "old lock").unwrap();
    }
    for _ in 0..2 {
        prepare_execution_database(&target).await.unwrap();
    }
    assert!(!source.exists());
    for name in [
        "startup.lock",
        "execution.lock",
        "execution.sqlite.worktrees.lock",
        "execution.sqlite-wal",
        "execution.sqlite-shm",
    ] {
        assert!(!source.with_file_name(name).exists());
    }
    assert_eq!(
        std::fs::read_to_string(history.join("retained.jsonl")).unwrap(),
        "retained facts"
    );
    let mut db = connection(&target).await;
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM execution_sessions WHERE session_id='kept'")
            .fetch_one(&mut db)
            .await
            .unwrap();
    assert_eq!(count, 1);
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&mut db)
        .await
        .unwrap();
    assert_eq!(version, 1);
}

#[tokio::test]
async fn legacy_lock_holders_prevent_import_and_cleanup() {
    for name in [
        "startup.lock",
        "execution.lock",
        "execution.sqlite.worktrees.lock",
    ] {
        let home = tempfile::tempdir().unwrap();
        let target = home.path().join("talos.db");
        let source = legacy(&target).await;
        let guard = std_fs()
            .try_shared_file_lock(&source.with_file_name(name))
            .unwrap()
            .unwrap();
        assert!(prepare_execution_database(&target)
            .await
            .unwrap_err()
            .is_code(ErrorCode::SessionHeld));
        assert!(source.exists());
        assert!(!target.exists());
        drop(guard);
        prepare_execution_database(&target).await.unwrap();
        assert!(!source.exists());
    }
}

#[tokio::test]
async fn interrupted_cleanup_retries_after_the_committed_import() {
    let home = tempfile::tempdir().unwrap();
    let target = home.path().join("talos.db");
    let source = legacy(&target).await;
    interrupted_import(&target, &source).await;
    // A crash may leave auxiliary files after the already imported main file was removed.
    std::fs::remove_file(&source).unwrap();
    for suffix in ["-wal", "-shm"] {
        std::fs::write(
            source.with_file_name(format!("execution.sqlite{suffix}")),
            "retired",
        )
        .unwrap();
    }
    prepare_execution_database(&target).await.unwrap();
    for name in [
        "execution.sqlite",
        "execution.sqlite-wal",
        "execution.sqlite-shm",
    ] {
        assert!(!source.with_file_name(name).exists());
    }
    prepare_execution_database(&target).await.unwrap();
}

#[tokio::test]
async fn cleanup_never_discards_source_rows_written_after_the_import_committed() {
    let home = tempfile::tempdir().unwrap();
    let target = home.path().join("talos.db");
    let source = legacy(&target).await;
    interrupted_import(&target, &source).await;
    let mut db = connection(&source).await;
    sqlx::query("INSERT INTO sessions(session_id,binding_json) VALUES('not-imported','{}')")
        .execute(&mut db)
        .await
        .unwrap();
    db.close().await.unwrap();
    assert!(prepare_execution_database(&target)
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    assert!(source.exists());
    let mut db = connection(&source).await;
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM sessions WHERE session_id='not-imported'")
            .fetch_one(&mut db)
            .await
            .unwrap();
    assert_eq!(count, 1);
}

#[tokio::test]
async fn existing_schema_without_import_proof_preserves_the_legacy_database() {
    let home = tempfile::tempdir().unwrap();
    let target = home.path().join("talos.db");
    let mut db = connection(&target).await;
    sqlx::raw_sql(EXECUTION_SCHEMA)
        .execute(&mut db)
        .await
        .unwrap();
    sqlx::raw_sql(talos_agent_store::EXECUTION_ACTIVATION)
        .execute(&mut db)
        .await
        .unwrap();
    db.close().await.unwrap();
    let source = legacy(&target).await;
    assert!(prepare_execution_database(&target)
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    assert!(source.exists());
}

#[tokio::test]
async fn unimportable_orphaned_wal_is_retained() {
    let home = tempfile::tempdir().unwrap();
    let target = home.path().join("talos.db");
    let wal = home.path().join("worker/execution.sqlite-wal");
    std::fs::create_dir_all(wal.parent().unwrap()).unwrap();
    std::fs::write(&wal, "recoverable legacy bytes").unwrap();
    assert!(prepare_execution_database(&target)
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    assert_eq!(
        std::fs::read_to_string(wal).unwrap(),
        "recoverable legacy bytes"
    );
}

#[tokio::test]
async fn a_failed_import_transaction_never_retires_the_source() {
    let home = tempfile::tempdir().unwrap();
    let target = home.path().join("talos.db");
    let source = legacy(&target).await;
    let mut db = connection(&target).await;
    sqlx::query("CREATE TABLE execution_sessions(collision INTEGER)")
        .execute(&mut db)
        .await
        .unwrap();
    db.close().await.unwrap();
    assert!(prepare_execution_database(&target).await.is_err());
    assert!(source.exists());
    let mut db = connection(&source).await;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions WHERE session_id='kept'")
        .fetch_one(&mut db)
        .await
        .unwrap();
    assert_eq!(count, 1);
}

#[tokio::test]
async fn cleanup_retains_a_source_whose_public_offset_counter_advanced() {
    let home = tempfile::tempdir().unwrap();
    let target = home.path().join("talos.db");
    let source = legacy(&target).await;
    interrupted_import(&target, &source).await;
    let mut db = connection(&source).await;
    sqlx::query("INSERT INTO sqlite_sequence(name,seq) VALUES('agent_events',100)")
        .execute(&mut db)
        .await
        .unwrap();
    db.close().await.unwrap();
    assert!(prepare_execution_database(&target)
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    assert!(source.exists());
}

#[tokio::test]
async fn cleanup_retains_source_deletions_that_are_not_reflected_in_the_committed_copy() {
    let home = tempfile::tempdir().unwrap();
    let target = home.path().join("talos.db");
    let source = legacy(&target).await;
    interrupted_import(&target, &source).await;
    let mut db = connection(&source).await;
    sqlx::query("DELETE FROM sessions WHERE session_id='kept'")
        .execute(&mut db)
        .await
        .unwrap();
    db.close().await.unwrap();
    assert!(prepare_execution_database(&target)
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    assert!(source.exists());
}
