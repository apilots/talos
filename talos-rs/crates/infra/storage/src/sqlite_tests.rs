use super::*;
use std::sync::Arc;
use tokio::sync::oneshot;

#[tokio::test]
async fn read_snapshot_keeps_its_cut_and_releases_a_dropped_connection() {
    let home = tempfile::tempdir().unwrap();
    let storage = SqliteStorage::new_with_max_connections(
        home.path().join("snapshot.db").to_str().unwrap(),
        2,
    )
    .await
    .unwrap();
    storage
        .execute("CREATE TABLE snapshot_value (value INTEGER NOT NULL)", &[])
        .await
        .unwrap();
    storage
        .execute("INSERT INTO snapshot_value VALUES (1)", &[])
        .await
        .unwrap();
    let mut writer = storage.begin_transaction().await.unwrap();
    writer
        .execute("UPDATE snapshot_value SET value = 2", &[])
        .await
        .unwrap();
    let mut reader = tokio::time::timeout(Duration::from_secs(1), storage.begin_read_transaction())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        reader
            .query("SELECT value FROM snapshot_value", &[])
            .await
            .unwrap()[0]
            .get_i64("value"),
        Some(1)
    );
    writer.commit().await.unwrap();
    assert_eq!(
        reader
            .query("SELECT value FROM snapshot_value", &[])
            .await
            .unwrap()[0]
            .get_i64("value"),
        Some(1)
    );
    assert_eq!(
        reader
            .execute("UPDATE snapshot_value SET value = 3", &[])
            .await
            .unwrap_err()
            .error_code(),
        talos_error::ErrorCode::InvalidRequest
    );
    drop(reader);
    let _connection = storage.pool.acquire().await.unwrap();
    let rows = tokio::time::timeout(
        Duration::from_secs(1),
        storage.query("SELECT value FROM snapshot_value", &[]),
    )
    .await
    .expect("dropping a read snapshot must release the other pooled connection")
    .unwrap();
    assert_eq!(rows[0].get_i64("value"), Some(2));
}

#[tokio::test]
async fn nullable_values_remain_absent_in_pool_and_transaction_reads() {
    let storage = SqliteStorage::new_with_max_connections(":memory:", 1)
        .await
        .unwrap();
    storage
        .execute(
            "CREATE TABLE nullable_values (optional_text TEXT, optional_number INTEGER, empty_text TEXT NOT NULL, zero_number INTEGER NOT NULL)",
            &[],
        )
        .await
        .unwrap();
    storage
        .execute(
            "INSERT INTO nullable_values VALUES (NULL, NULL, '', 0)",
            &[],
        )
        .await
        .unwrap();

    let assert_absent = |row: &Row| {
        assert_eq!(row.get("optional_text"), Some(&Value::Null));
        assert_eq!(row.get("optional_number"), Some(&Value::Null));
        assert_eq!(row.get_string("optional_text"), None);
        assert_eq!(row.get_i64("optional_number"), None);
        assert_eq!(row.get_string("empty_text").as_deref(), Some(""));
        assert_eq!(row.get_i64("zero_number"), Some(0));
    };
    let rows = storage
        .query("SELECT * FROM nullable_values", &[])
        .await
        .unwrap();
    assert_absent(&rows[0]);
    let mut transaction = storage.begin_transaction().await.unwrap();
    let rows = transaction
        .query("SELECT * FROM nullable_values", &[])
        .await
        .unwrap();
    assert_absent(&rows[0]);
    transaction.commit().await.unwrap();
}

#[tokio::test]
async fn test_sqlite_storage() {
    let storage = SqliteStorage::new(":memory:").await.unwrap();

    storage
        .execute(
            "CREATE TABLE storage_test (id INTEGER PRIMARY KEY, value TEXT NOT NULL)",
            &[],
        )
        .await
        .unwrap();

    let row = Row::new(
        vec!["id".to_string(), "value".to_string()],
        vec![Value::Number(1.into()), Value::String("stored".to_string())],
    );

    storage.insert("storage_test", &row).await.unwrap();

    let rows = storage
        .query("SELECT * FROM storage_test", &[])
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].get_string("value").as_deref(), Some("stored"));
}

#[tokio::test]
async fn transaction_commits_or_rolls_back_all_writes() {
    let storage = SqliteStorage::new_with_max_connections(":memory:", 1)
        .await
        .unwrap();
    storage
        .execute(
            "CREATE TABLE transaction_test (id INTEGER PRIMARY KEY, value TEXT NOT NULL)",
            &[],
        )
        .await
        .unwrap();

    let mut committed = storage.begin_transaction().await.unwrap();
    committed
        .execute(
            "INSERT INTO transaction_test (id, value) VALUES (?, ?)",
            &["1", "committed"],
        )
        .await
        .unwrap();
    assert_eq!(
        committed
            .query("SELECT value FROM transaction_test WHERE id = ?", &["1"])
            .await
            .unwrap()[0]
            .get_string("value")
            .as_deref(),
        Some("committed")
    );
    committed.commit().await.unwrap();

    let mut rolled_back = storage.begin_transaction().await.unwrap();
    rolled_back
        .execute(
            "INSERT INTO transaction_test (id, value) VALUES (?, ?)",
            &["2", "rolled-back"],
        )
        .await
        .unwrap();
    rolled_back.rollback().await.unwrap();

    let rows = storage
        .query("SELECT id FROM transaction_test ORDER BY id", &[])
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].get_i64("id"), Some(1));
}

#[tokio::test]
async fn dropped_transaction_rolls_back_without_losing_the_file_database() {
    let directory = tempfile::tempdir().unwrap();
    let database_path = directory.path().join("dropped-transaction.db");
    let storage = SqliteStorage::new_with_max_connections(database_path.to_str().unwrap(), 1)
        .await
        .unwrap();
    storage
        .execute(
            "CREATE TABLE dropped_transaction_test (id INTEGER PRIMARY KEY)",
            &[],
        )
        .await
        .unwrap();

    let mut transaction = storage.begin_transaction().await.unwrap();
    transaction
        .execute(
            "INSERT INTO dropped_transaction_test (id) VALUES (?)",
            &["1"],
        )
        .await
        .unwrap();
    drop(transaction);

    let rows = storage
        .query("SELECT id FROM dropped_transaction_test", &[])
        .await
        .unwrap();
    assert!(rows.is_empty());
}

#[tokio::test]
async fn concurrent_writers_wait_for_the_active_transaction() {
    let directory = tempfile::tempdir().unwrap();
    let database_path = directory.path().join("concurrent-writers.db");
    let storage = Arc::new(
        SqliteStorage::new_with_max_connections(database_path.to_str().unwrap(), 2)
            .await
            .unwrap(),
    );
    storage
        .execute(
            "CREATE TABLE concurrent_writes (id INTEGER PRIMARY KEY, value TEXT NOT NULL)",
            &[],
        )
        .await
        .unwrap();

    let mut first = storage.begin_transaction().await.unwrap();
    first
        .execute(
            "INSERT INTO concurrent_writes (id, value) VALUES (?, ?)",
            &["1", "first"],
        )
        .await
        .unwrap();

    let second_storage = storage.clone();
    let (started_tx, started_rx) = oneshot::channel();
    let second = tokio::spawn(async move {
        started_tx.send(()).unwrap();
        second_storage
            .execute(
                "INSERT INTO concurrent_writes (id, value) VALUES (?, ?)",
                &["2", "second"],
            )
            .await
    });
    started_rx.await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    first.commit().await.unwrap();

    second.await.unwrap().unwrap();
    let rows = storage
        .query("SELECT value FROM concurrent_writes ORDER BY id", &[])
        .await
        .unwrap();
    assert_eq!(
        rows.iter()
            .filter_map(|row| row.get_string("value"))
            .collect::<Vec<_>>(),
        vec!["first".to_string(), "second".to_string()]
    );
}

#[tokio::test]
async fn queued_foreground_write_precedes_the_next_background_transaction() {
    use std::future::{poll_fn, Future};
    use std::task::Poll;

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("priority.db");
    let storage = SqliteStorage::new(path.to_str().unwrap()).await.unwrap();
    storage
        .execute("CREATE TABLE writes (label TEXT NOT NULL)", &[])
        .await
        .unwrap();
    let mut first = storage.begin_background_transaction().await.unwrap();
    first
        .execute("INSERT INTO writes VALUES ('first background')", &[])
        .await
        .unwrap();

    let mut next_background = std::pin::pin!(storage.begin_background_transaction());
    poll_fn(|cx| {
        assert!(next_background.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
    let typed_storage = storage.clone();
    let mut foreground = std::pin::pin!(async {
        let _writer = typed_storage.lock_writer().await;
        sqlx::query_scalar::<_, String>("INSERT INTO writes VALUES ('foreground') RETURNING label")
            .fetch_one(typed_storage.pool())
            .await
    });
    poll_fn(|cx| {
        assert!(foreground.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
    first.commit().await.unwrap();
    tokio::select! {
        biased;
        _ = &mut next_background => panic!("Background acquired the writer ahead of queued foreground work"),
        result = &mut foreground => { assert_eq!(result.unwrap(), "foreground"); }
    }
    let mut next = next_background.await.unwrap();
    next.execute("INSERT INTO writes VALUES ('next background')", &[])
        .await
        .unwrap();
    next.commit().await.unwrap();
    let rows = storage
        .query("SELECT label FROM writes ORDER BY rowid", &[])
        .await
        .unwrap();
    let labels: Vec<_> = rows
        .iter()
        .map(|row| row.get_string("label").unwrap())
        .collect();
    assert_eq!(
        labels,
        ["first background", "foreground", "next background"]
    );
}

#[tokio::test]
async fn cancelled_begin_does_not_return_an_open_transaction_or_retain_the_writer() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cancelled-begin.db");
    let storage = SqliteStorage::new_with_max_connections(path.to_str().unwrap(), 1)
        .await
        .unwrap();
    storage
        .execute("CREATE TABLE writes (id INTEGER PRIMARY KEY)", &[])
        .await
        .unwrap();
    let writer = SqliteWriteTransaction::begin(storage.pool()).await.unwrap();

    // Signal from SQLite's VM, rather than sleeping and guessing whether BEGIN
    // reached the worker thread. The first writer keeps this BEGIN pending.
    let started = Arc::new(tokio::sync::Notify::new());
    let progress = started.clone();
    let options = SqliteConnectOptions::from_str(&SqliteStorage::normalize_connection_string(
        path.to_str().unwrap(),
    ))
    .unwrap()
    .busy_timeout(Duration::from_secs(5));
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .test_before_acquire(false)
        .after_connect(move |connection, _| {
            let progress = progress.clone();
            Box::pin(async move {
                connection
                    .lock_handle()
                    .await?
                    .set_progress_handler(1, move || {
                        progress.notify_one();
                        true
                    });
                Ok(())
            })
        })
        .connect_with(options)
        .await
        .unwrap();
    let pending_pool = pool.clone();
    let pending = tokio::spawn(async move { SqliteWriteTransaction::begin(&pending_pool).await });
    tokio::time::timeout(Duration::from_secs(5), started.notified())
        .await
        .unwrap();
    pending.abort();
    assert!(matches!(pending.await, Err(error) if error.is_cancelled()));
    writer.commit().await.unwrap();

    tokio::time::timeout(Duration::from_secs(5), async {
        let mut next = SqliteWriteTransaction::begin(&pool).await.unwrap();
        sqlx::query("INSERT INTO writes VALUES (1)")
            .execute(&mut *next)
            .await
            .unwrap();
        next.commit().await.unwrap();
        storage
            .execute("INSERT INTO writes VALUES (2)", &[])
            .await
            .unwrap();
    })
    .await
    .expect("cancelled BEGIN must release its connection and database writer");
    assert_eq!(
        storage
            .query("SELECT id FROM writes ORDER BY id", &[])
            .await
            .unwrap()
            .iter()
            .filter_map(|row| row.get_i64("id"))
            .collect::<Vec<_>>(),
        vec![1, 2]
    );
    pool.close().await;
}

#[tokio::test]
async fn with_write_tx_commits_rolls_back_and_preserves_original_error() {
    let storage = SqliteStorage::new_with_max_connections(":memory:", 1)
        .await
        .unwrap();
    storage
        .execute("CREATE TABLE tx_test (id INTEGER PRIMARY KEY)", &[])
        .await
        .unwrap();

    storage
        .with_write_tx(async |tx| {
            sqlx::query("INSERT INTO tx_test VALUES (1)")
                .execute(&mut **tx)
                .await
                .map_err(crate::storage_error("insert"))?;
            Ok(())
        })
        .await
        .unwrap();

    let err = storage
        .with_write_tx(async |tx| -> TalosResult<()> {
            sqlx::query("INSERT INTO tx_test VALUES (2)")
                .execute(&mut **tx)
                .await
                .map_err(crate::storage_error("insert"))?;
            Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "business error",
            ))
        })
        .await
        .unwrap_err();
    assert!(err.is_code(talos_error::ErrorCode::InvalidRequest));

    // When rollback itself fails, the original operation error must still win.
    let err = storage
        .with_write_tx(async |tx| -> TalosResult<()> {
            drop(tx.connection.take());
            Err(TalosError::new(
                talos_error::ErrorCode::Conflict,
                "original failure",
            ))
        })
        .await
        .unwrap_err();
    assert!(err.is_code(talos_error::ErrorCode::Conflict));

    let rows = storage
        .query("SELECT id FROM tx_test ORDER BY id", &[])
        .await
        .unwrap();
    assert_eq!(
        rows.iter()
            .filter_map(|r| r.get_i64("id"))
            .collect::<Vec<_>>(),
        vec![1]
    );
}

#[tokio::test]
async fn in_memory_storages_share_pool_connections_isolate_instances_and_survive_connection_drop() {
    // (a) Single in-memory SqliteStorage shares tables and rows across concurrent pooled connections.
    let storage = SqliteStorage::new(":memory:").await.unwrap();
    storage
        .execute(
            "CREATE TABLE mem_shared (id INTEGER PRIMARY KEY, label TEXT NOT NULL)",
            &[],
        )
        .await
        .unwrap();
    storage
        .execute("INSERT INTO mem_shared VALUES (1, 'seed')", &[])
        .await
        .unwrap();

    // Hold 4 pooled connections open simultaneously while querying on the 5th.
    let mut held = Vec::new();
    for _ in 0..4 {
        held.push(storage.pool().acquire().await.unwrap());
    }
    let rows = storage
        .query("SELECT label FROM mem_shared WHERE id = 1", &[])
        .await
        .unwrap();
    assert_eq!(rows[0].get_string("label").as_deref(), Some("seed"));
    drop(held);

    // (b) Two separate in-memory instances are strictly isolated from each other.
    let other = SqliteStorage::new(":memory:").await.unwrap();
    assert!(!other.table_exists("mem_shared").await.unwrap());

    // (c) max_connections = 1 retains tables and rows even after a connection is detached/dropped.
    let single = SqliteStorage::new_with_max_connections(":memory:", 1)
        .await
        .unwrap();
    single
        .execute(
            "CREATE TABLE mem_persist (id INTEGER PRIMARY KEY, value TEXT NOT NULL)",
            &[],
        )
        .await
        .unwrap();
    single
        .execute("INSERT INTO mem_persist VALUES (1, 'kept')", &[])
        .await
        .unwrap();

    let dropped_tx = single.begin_transaction().await.unwrap();
    // Dropping an uncommitted SqliteWriteTransaction detaches and closes the sole pooled connection.
    drop(dropped_tx);

    let persisted = single
        .query("SELECT value FROM mem_persist WHERE id = 1", &[])
        .await
        .unwrap();
    assert_eq!(persisted[0].get_string("value").as_deref(), Some("kept"));
}
