use super::*;

async fn create_handoff_queue(storage: &talos_storage::SqliteStorage) {
    storage
        .execute(
            "CREATE TABLE pending_handoffs(
            receipt TEXT NOT NULL UNIQUE DEFAULT(lower(hex(randomblob(16)))),
            owner TEXT NOT NULL,node TEXT NOT NULL,kind TEXT NOT NULL,
            resource TEXT NOT NULL,payload TEXT NOT NULL);
         CREATE INDEX pending_by_binding ON pending_handoffs(owner,node)",
            &[],
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn last_ack_retires_the_queue_even_with_a_late_duplicate() {
    let storage = crate::sqlite_helpers::in_memory_sqlite().await.unwrap();
    create_handoff_queue(&storage).await;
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
    let (row, pending) = next(
        &storage,
        "other",
        "node",
        Some(Outcome::Imported("r".into())),
    )
    .await
    .unwrap();
    assert!(row.is_none() && pending);
    assert!(next(&storage, "owner", "node", None)
        .await
        .unwrap()
        .0
        .is_some());
    for _ in 0..2 {
        assert!(
            !next(
                &storage,
                "owner",
                "node",
                Some(Outcome::Imported("r".into()))
            )
            .await
            .unwrap()
            .1
        );
    }
    assert!(storage.query("SELECT name FROM sqlite_master WHERE name='pending_handoffs' OR name LIKE 'protect_pending_%'", &[]).await.unwrap().is_empty());
}

#[tokio::test]
async fn offline_import_does_not_block_other_computers_on_a_writer() {
    let dir = tempfile::tempdir().unwrap();
    let storage =
        crate::sqlite_helpers::file_backed_sqlite(&dir.path().join("handoff.db"), 3).await;
    create_handoff_queue(&storage).await;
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

#[tokio::test]
async fn missing_journal_retains_history_without_blocking_another_sessions_notice() {
    use crate::migration::{run_migrations, test_migrations_dir};
    use crate::session::{DatabaseSessionStore, SessionStore};
    let storage =
        std::sync::Arc::new(crate::sqlite_helpers::sqlite_before_migration(202612200001).await);
    let pool = storage.pool();
    for id in ["a", "b"] {
        sqlx::query("INSERT INTO sessions(session_key,user_id,agent_id,workspace_id,source_type,source_provider,environment_json,conf_json,usage_json,created_at,last_activity,execution_node_id) VALUES (?,'u','agent','workspace','http','http','{}','{}','{}',1,1,'embedded')")
            .bind(id).execute(pool).await.unwrap();
    }
    let notice = talos_agent_api::AgentSystemNotice {
        level: talos_types::TalosTimelineNoticeLevel::Warning,
        content: talos_agent_api::SystemNoticeContent::Text("notice".into()),
    };
    sqlx::query(r#"INSERT INTO agent_events(event_seq,session_id,turn_id,sequence,occurred_at,persisted_at,payload_json)
        VALUES (15,'a','t',1,1,1,'{"type":"turnStarted","data":{}}'), (16,'b','t',NULL,1,2,?)"#)
        .bind(serde_json::to_string(&notice).unwrap()).execute(pool).await.unwrap();
    run_migrations(pool, &test_migrations_dir()).await.unwrap();
    let original: (String, String) = sqlx::query_as(
        "SELECT receipt,payload FROM pending_handoffs WHERE resource='a' AND kind='timeline'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let worker = talos_agent_store::WorkerExecutionStore::open(&dir.path().join("worker.sqlite"))
        .await
        .unwrap();
    for _ in 0..2 {
        run_migrations(pool, &test_migrations_dir()).await.unwrap();
        assert!(deliver(storage.as_ref(), "u", "embedded", |batch| Box::pin(
            worker.import_handoff("u", batch)
        ))
        .await
        .unwrap());
        let retained: Vec<(String, String)> =
            sqlx::query_as("SELECT receipt,payload FROM pending_handoffs")
                .fetch_all(pool)
                .await
                .unwrap();
        assert_eq!(retained.as_slice(), std::slice::from_ref(&original));
        let sessions = DatabaseSessionStore::new(storage.clone()).await.unwrap();
        assert!(sessions
            .ensure_handoff_available("a")
            .await
            .unwrap_err()
            .is_code(ErrorCode::Conflict));
        assert!(sessions.get_session_record("b").await.unwrap().is_some());
        let page = worker
            .session_timeline(
                "u",
                agent_protocol::SessionTimelineRequest {
                    session_id: "b".into(),
                    agent_id: "agent".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(page.positions.len(), 1);
        assert_eq!(page.positions[0].event_seq, 16);
        let saved: talos_agent_api::TimelineSystemNotice =
            serde_json::from_str(page.positions[0].notice_json.as_deref().unwrap()).unwrap();
        assert_eq!(saved.notice, notice);
    }
}
