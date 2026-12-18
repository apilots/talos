use super::forward_tests::admit_forward;
use super::reconciliation_tests::{ctx_with_policy, run_events_for};
use super::reservation_tests::race_reservations;
use super::*;
use agent_protocol::AgentExecutionCommand;

async fn prepare(store: &WorkerExecutionStore, id: &str) -> Box<WorkerDeliveryPreparedSubmission> {
    let WorkerDeliveryPreparationOutcome::Ready(attempt) = store
        .prepare_delivery_admission(id, "alice", true, false, Ok(ctx_with_policy(None, None)))
        .await
        .unwrap()
    else {
        panic!("expected ready attempt");
    };
    attempt
}

#[tokio::test]
async fn rejection_rollback_replacement_and_lost_ack_keep_exact_attempt_identity() {
    let (dir, store) = open_store().await;
    let target = seed_primary(&store, "target", "agent", "seed", true).await;
    seed_primary(&store, "other", "agent", "seed", true).await;
    let req = client_text_req("alice", "key", "target", "body");
    let limits = WorkerDeliveryLimits::default();
    let first = race_reservations(&store, &req).await;
    let stale = prepare(&store, &first.delivery_id).await;
    let rejection = WorkerDeliverySubmissionOutcome::RejectPreStart {
        reason: "withdrawn",
    };
    let rejected = store
        .settle_delivery_submission_outcome(&stale, "alice", rejection)
        .await
        .unwrap();
    assert!(matches!(
        rejected.status,
        WorkerDeliveryReceiptStatus::Rejected { .. }
    ));
    assert_eq!(store.replay_delivery(&req).await.unwrap(), None);
    let next = race_reservations(&store, &req).await;
    assert_eq!(next.delivery_id, first.delivery_id);
    assert!(next.fifo_seq > first.fifo_seq);
    let attempt = prepare(&store, &next.delivery_id).await;
    assert_ne!(attempt.command, stale.command);
    assert!(store
        .settle_delivery_submission_outcome(
            &stale,
            "alice",
            WorkerDeliverySubmissionOutcome::RejectPreStart { reason: "late" }
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    let cmd = AgentExecutionCommand::Run {
        params: Box::new(attempt.canonical_run_params()),
    };
    sqlx::query("CREATE TRIGGER interrupt_dequeue AFTER DELETE ON session_deliveries BEGIN SELECT RAISE(ABORT, 'before commit'); END").execute(&store.pool).await.unwrap();
    assert!(store
        .admit(&target, &cmd, run_events_for(&cmd), &checkpoint(2))
        .await
        .is_err());
    assert_eq!(
        store.replay_delivery(&req).await.unwrap(),
        Some(next.clone())
    );
    sqlx::query("DROP TRIGGER interrupt_dequeue")
        .execute(&store.pool)
        .await
        .unwrap();
    store.pool.close().await;
    let path = dir.path().join("worker.sqlite");
    let store = WorkerExecutionStore::open(&path).await.unwrap();
    assert_eq!(prepare(&store, &next.delivery_id).await, attempt);
    store
        .admit(&target, &cmd, run_events_for(&cmd), &checkpoint(2))
        .await
        .unwrap();
    store.pool.close().await;
    let store = WorkerExecutionStore::open(&path).await.unwrap();
    assert!(store
        .settle_delivery_submission_outcome(
            &stale,
            "alice",
            WorkerDeliverySubmissionOutcome::KeepUncertain
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    let admitted = WorkerDeliveryReceipt {
        status: WorkerDeliveryReceiptStatus::Admitted {
            turn: AgentTurnRef::new("target", &attempt.turn_id),
        },
        ..next
    };
    assert_eq!(
        store.reserve_delivery(&req, limits).await.unwrap(),
        admitted
    );
    assert_eq!(total_delivery_rows(&store).await, 0);
    let changed = client_text_req("alice", "key", "other", "body");
    assert!(store
        .reserve_delivery(&changed, limits)
        .await
        .unwrap_err()
        .is_code(ErrorCode::IdempotencyConflict));
    finish_turn(&store, &target, &attempt.turn_id, 3, vec![]).await;
    assert_eq!(
        store.reserve_delivery(&req, limits).await.unwrap(),
        admitted
    );
    store.clear(&target, 0).await.unwrap();
    let fresh = race_reservations(&store, &req).await;
    assert_ne!(fresh.delivery_id, first.delivery_id);
    let new_attempt = prepare(&store, &fresh.delivery_id).await;
    let cmd = AgentExecutionCommand::Run {
        params: Box::new(new_attempt.canonical_run_params()),
    };
    store
        .admit(&target, &cmd, run_events_for(&cmd), &checkpoint(2))
        .await
        .unwrap();
    assert_eq!(total_delivery_rows(&store).await, 0);
}

#[tokio::test]
async fn draining_three_times_capacity_keeps_only_unfinished_attempts() {
    let (_dir, store) = open_store().await;
    let target = seed_primary(&store, "target", "agent", "seed", true).await;
    let limits = WorkerDeliveryLimits::default();
    for batch in 0..3 {
        let mut ids = Vec::new();
        for i in 0..limits.max_pending_per_target.get() {
            let req = client_text_req("alice", &format!("{batch}-{i}"), "target", "body");
            ids.push(
                store
                    .reserve_delivery(&req, limits)
                    .await
                    .unwrap()
                    .delivery_id,
            );
        }
        for (i, id) in ids.iter().enumerate() {
            let attempt = admit_forward(&store, id).await;
            finish_turn(&store, &target, &attempt.turn_id, 3, vec![]).await;
            assert_eq!(
                total_delivery_rows(&store).await,
                (ids.len() - i - 1) as i64
            );
        }
    }
}
