use super::*;
use crate::execution::{connection_options, MIGRATOR};
use sqlx::{migrate::Migrator, Connection, Executor, SqliteConnection};

async fn legacy_copy(dir: &tempfile::TempDir, version: i64) -> SqliteConnection {
    let path = dir.path().join("copy.sqlite");
    let mut db = SqliteConnection::connect_with(&connection_options(&path).create_if_missing(true))
        .await
        .unwrap();
    Migrator {
        migrations: std::borrow::Cow::Owned(
            MIGRATOR
                .iter()
                .filter(|m| m.version <= version)
                .cloned()
                .collect(),
        ),
        ..Migrator::DEFAULT
    }
    .run_direct(&mut db)
    .await
    .unwrap();
    sqlx::query("ATTACH DATABASE ? AS source")
        .bind(dir.path().join("worker.sqlite").to_str().unwrap())
        .execute(&mut db)
        .await
        .unwrap();
    db.execute("INSERT INTO sessions SELECT * FROM source.sessions;
                INSERT INTO delivery_chains SELECT chain_root_delivery_id,user_id,turn_root_key,hop_count FROM source.delivery_chains;
                INSERT INTO agent_events SELECT * FROM source.agent_events;
                INSERT INTO turn_admissions(session_id,generation,turn_id,input_id,request_json,first_offset,last_offset) SELECT session_id,generation,turn_id,input_id,request_json,first_offset,last_offset FROM source.turn_admissions;").await.unwrap();
    std::fs::rename(
        dir.path().join("worker.sqlite.history"),
        dir.path().join("copy.sqlite.history"),
    )
    .unwrap();
    db
}

#[tokio::test]
async fn first_queue_schema_upgrades_reserved_ids_without_preparation_columns() {
    let (dir, store) = open_store().await;
    seed_primary(&store, "target", "agent", "seed", true).await;
    let req = client_text_req("alice", "old", "target", "body");
    let receipt = store
        .reserve_delivery(&req, Default::default())
        .await
        .unwrap();
    store.pool.close().await;
    let mut db = legacy_copy(&dir, 13).await;
    sqlx::query("INSERT INTO session_deliveries
        SELECT fifo_seq,delivery_id,?,request_fingerprint,requester_kind,user_id,client_request_id,
               caller_session_id,caller_turn_id,caller_agent_id,caller_call_id,caller_generation,
               target_session_id,target_generation,authorized_after_event_seq,chain_root_delivery_id,parent_delivery_id,
               input_kind,message_id,author_json,message_text,forward_source_session_id,forward_source_turn_id,forward_source_generation,
               'pending',NULL,NULL,created_at FROM source.session_deliveries").bind(validation::delivery_request_key(&req.requester).unwrap()).execute(&mut db).await.unwrap();
    db.close().await.unwrap();
    let store = WorkerExecutionStore::open(&dir.path().join("copy.sqlite"))
        .await
        .unwrap();
    assert_eq!(store.replay_delivery(&req).await.unwrap(), Some(receipt));
}

#[tokio::test]
async fn inconsistent_legacy_admission_rolls_back_then_retry_preserves_random_ids_and_fifo() {
    let (dir, store) = open_store().await;
    let target = seed_primary(&store, "target", "agent", "seed", true).await;
    let req = client_text_req("alice", "old", "target", "body");
    let first = store
        .reserve_delivery(&req, Default::default())
        .await
        .unwrap();
    let random = uuid::Uuid::new_v4().to_string();
    sqlx::query("UPDATE session_deliveries SET delivery_id=? WHERE delivery_id=?")
        .bind(&random)
        .bind(&first.delivery_id)
        .execute(&store.pool)
        .await
        .unwrap();
    sqlx::query("CREATE TABLE snapshot AS SELECT * FROM session_deliveries WHERE 0")
        .execute(&store.pool)
        .await
        .unwrap();
    sqlx::query("CREATE TRIGGER snapshot_attempt BEFORE DELETE ON session_deliveries BEGIN INSERT INTO snapshot SELECT * FROM session_deliveries WHERE fifo_seq=OLD.fifo_seq; END").execute(&store.pool).await.unwrap();
    let admitted = forward_tests::admit_forward(&store, &random).await;
    finish_turn(&store, &target, &admitted.turn_id, 3, vec![]).await;
    let expected = store.replay_delivery(&req).await.unwrap();
    let pending = client_text_req("alice", "pending", "target", "pending");
    let queued = store
        .reserve_delivery(&pending, Default::default())
        .await
        .unwrap();
    let ctx = store
        .latest_session_prepared_context("target", 0)
        .await
        .unwrap()
        .unwrap();
    let prepared = store
        .prepare_delivery_admission(&queued.delivery_id, "alice", true, false, Ok(ctx.clone()))
        .await
        .unwrap();
    let rejected = client_text_req("alice", "rejected", "target", "rejected");
    let denied = store
        .reserve_delivery(&rejected, Default::default())
        .await
        .unwrap();
    store.pool.close().await;
    let mut db = legacy_copy(&dir, 18).await;
    db.execute("INSERT INTO session_deliveries
        SELECT fifo_seq,delivery_id,request_key,request_fingerprint,requester_kind,user_id,client_request_id,
               caller_session_id,caller_turn_id,caller_agent_id,caller_call_id,caller_generation,
               target_session_id,target_generation,authorized_after_event_seq,chain_root_delivery_id,parent_delivery_id,
               input_kind,message_id,author_json,message_text,forward_source_session_id,forward_source_turn_id,forward_source_generation,
               'pending',NULL,NULL,created_at,prepared_command_key,prepared_request_id,prepared_turn_id,prepared_input_id,prepared_context_json,prepared_at,submission_state
        FROM (SELECT * FROM source.snapshot UNION ALL SELECT * FROM source.session_deliveries);
        UPDATE session_deliveries SET status='admitted',submission_state='admitted',admitted_turn_id=prepared_turn_id,message_text='tampered' WHERE client_request_id='old';
        UPDATE session_deliveries SET status='rejected',submission_state='rejected',rejected_reason='withdrawn' WHERE client_request_id='rejected';").await.unwrap();
    for request in [&req, &pending, &rejected] {
        let raw = validation::delivery_request_key(&request.requester).unwrap();
        sqlx::query("UPDATE session_deliveries SET request_key=? WHERE request_key=?")
            .bind(&raw)
            .bind(validation::digest(&raw))
            .execute(&mut db)
            .await
            .unwrap();
    }
    let path = dir.path().join("copy.sqlite");
    assert!(WorkerExecutionStore::open(&path).await.is_err());
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM session_deliveries")
            .fetch_one(&mut db)
            .await
            .unwrap(),
        3
    );
    db.execute("UPDATE session_deliveries SET message_text='body' WHERE client_request_id='old'")
        .await
        .unwrap();
    for mutation in [
        "UPDATE session_deliveries SET client_request_id='wrong' WHERE client_request_id='old'",
        "UPDATE session_deliveries SET prepared_request_id=NULL WHERE client_request_id='pending'",
    ] {
        db.execute("CREATE TABLE saved AS SELECT * FROM session_deliveries")
            .await
            .unwrap();
        db.execute(mutation).await.unwrap();
        assert!(WorkerExecutionStore::open(&path).await.is_err());
        db.execute("DELETE FROM session_deliveries; INSERT INTO session_deliveries SELECT * FROM saved; DROP TABLE saved;").await.unwrap();
    }
    db.close().await.unwrap();
    for _ in 0..2 {
        let store = WorkerExecutionStore::open(&path).await.unwrap();
        assert_eq!(store.replay_delivery(&req).await.unwrap(), expected);
        assert_eq!(store.replay_delivery(&rejected).await.unwrap(), None);
        assert_eq!(
            store
                .pending_deliveries_for_target("target", "alice")
                .await
                .unwrap(),
            vec![queued.clone()]
        );
        assert_eq!(
            store
                .prepare_delivery_admission(
                    &queued.delivery_id,
                    "alice",
                    true,
                    false,
                    Ok(ctx.clone())
                )
                .await
                .unwrap(),
            prepared
        );
        assert_eq!(total_delivery_rows(&store).await, 1);
        store.pool.close().await;
    }
    let store = WorkerExecutionStore::open(&path).await.unwrap();
    assert!(
        store
            .reserve_delivery(&rejected, Default::default())
            .await
            .unwrap()
            .fifo_seq
            > denied.fifo_seq
    );
}
