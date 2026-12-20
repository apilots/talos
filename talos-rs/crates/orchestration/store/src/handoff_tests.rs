use super::*;

#[tokio::test]
async fn last_ack_retires_the_queue_even_with_a_late_duplicate() {
    let storage = crate::sqlite_helpers::in_memory_sqlite().await.unwrap();
    storage
        .execute(include_str!("handoff/create.sql"), &[])
        .await
        .unwrap();
    storage
        .execute(include_str!("handoff/guard.sql"), &[])
        .await
        .unwrap();
    storage
        .execute(
            "INSERT INTO pending_handoffs VALUES('r','owner','node','session','id','{}')",
            &[],
        )
        .await
        .unwrap();
    let (row, pending) = next(&storage, "other", "node", Some("r")).await.unwrap();
    assert!(row.is_none() && pending);
    assert!(next(&storage, "owner", "node", None)
        .await
        .unwrap()
        .0
        .is_some());
    for _ in 0..2 {
        assert!(!next(&storage, "owner", "node", Some("r")).await.unwrap().1);
    }
    assert!(storage.query("SELECT name FROM sqlite_master WHERE name='pending_handoffs' OR name LIKE 'protect_pending_%'", &[]).await.unwrap().is_empty());
}

#[tokio::test]
async fn offline_import_does_not_block_other_computers_on_a_writer() {
    let dir = tempfile::tempdir().unwrap();
    let storage =
        crate::sqlite_helpers::file_backed_sqlite(&dir.path().join("handoff.db"), 3).await;
    storage
        .execute(include_str!("handoff/create.sql"), &[])
        .await
        .unwrap();
    storage
        .execute(
            "INSERT INTO pending_handoffs VALUES('r','owner','offline','session','id','{}')",
            &[],
        )
        .await
        .unwrap();
    let mut writer = storage.pool().acquire().await.unwrap();
    sqlx::query("BEGIN IMMEDIATE")
        .execute(&mut *writer)
        .await
        .unwrap();
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        next(storage.as_ref(), "owner", "online", None),
    )
    .await;
    sqlx::query("ROLLBACK").execute(&mut *writer).await.unwrap();
    let (row, pending) = result.unwrap().unwrap();
    assert!(row.is_none() && pending);
}
