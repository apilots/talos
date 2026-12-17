use super::super::{scan, SessionDeliveryDrainState};
use super::*;

async fn drain_once_isolated(
    worker: &TalosWorker,
    local_drain: &SessionDeliveryDrainState,
) -> usize {
    scan::drain_pending_deliveries_inner(
        &worker.delivery_admission,
        &worker.execution_boundary,
        local_drain,
        &worker.queue_owner_leases,
        local_drain.max_sessions_per_scan(),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn restricted_scan_scope_and_bounded_round_robin_prevent_starvation() {
    let home = tempfile::tempdir().unwrap();
    let mock = MockLlmServer::start().await;
    let (worker, template) = build_worker(home.path(), &mock.endpoint).await;
    worker.set_delivery_scan_scope(SessionScanScope::Disabled);

    for name in ["s-a", "s-b", "s-c"] {
        let ctx = session_for(&template, name);
        seed_idle_session(&worker.execution_store, &ctx, &format!("t-{name}")).await;
    }

    // Hold s-a so it cannot drain.
    let epoch1 = worker.claim_session_queue_owner("owner-1").await.unwrap();
    worker
        .publish_session_queue_priority(SessionQueuePriorityUpdate {
            session_id: "s-a".into(),
            generation: 0,
            owner_id: "owner-1".into(),
            owner_epoch: epoch1,
            revision: 1,
            pending_user_count: 0,
            queue_held: true,
        })
        .await
        .unwrap();

    let da = reserve_client_text(&worker.execution_store, "r-a", "s-a", "for a").await;
    let db = reserve_client_text(&worker.execution_store, "r-b", "s-b", "for b").await;
    let dc = reserve_client_text(&worker.execution_store, "r-c", "s-c", "for c").await;

    // Disabled scope does not admit anything.
    assert_eq!(worker.drain_pending_deliveries_once().await.unwrap(), 0);
    assert_eq!(mock.calls.load(Ordering::SeqCst), 0);

    // Selected scope drains only s-b.
    worker.set_delivery_scan_scope(SessionScanScope::Selected);
    worker.select_delivery_scan_session("s-b");
    let sb = wait_for_receipt(&worker.execution_store, &db.delivery_id, |s| {
        matches!(s, WorkerDeliveryReceiptStatus::Admitted { .. })
    })
    .await;
    assert!(matches!(sb, WorkerDeliveryReceiptStatus::Admitted { .. }));
    assert_eq!(
        worker
            .execution_store
            .delivery_receipt(&dc.delivery_id, "alice")
            .await
            .unwrap()
            .unwrap()
            .status,
        WorkerDeliveryReceiptStatus::Pending
    );

    // Isolate bounded round-robin cursor progress from the background scanner: disable background
    // scanning and run the real drain against a local budget-1 state (s-a held -> cursor advances
    // -> s-c drains without starvation or background free progress).
    worker.set_delivery_scan_scope(SessionScanScope::Disabled);
    let local_drain = SessionDeliveryDrainState::with_limits(
        1,
        Duration::from_millis(250),
        Duration::from_secs(5),
    );
    assert_eq!(drain_once_isolated(&worker, &local_drain).await, 0);
    assert_eq!(drain_once_isolated(&worker, &local_drain).await, 1);
    let sc = worker
        .execution_store
        .delivery_receipt(&dc.delivery_id, "alice")
        .await
        .unwrap()
        .unwrap()
        .status;
    assert!(matches!(sc, WorkerDeliveryReceiptStatus::Admitted { .. }));
    assert_eq!(
        worker
            .execution_store
            .delivery_receipt(&da.delivery_id, "alice")
            .await
            .unwrap()
            .unwrap()
            .status,
        WorkerDeliveryReceiptStatus::Pending
    );

    worker.shutdown().await.unwrap();
}

#[tokio::test]
async fn fair_cursor_progress_under_continuous_urgent_traffic() {
    let home = tempfile::tempdir().unwrap();
    let mock = MockLlmServer::start().await;
    let (worker, template) = build_worker(home.path(), &mock.endpoint).await;
    worker.set_delivery_scan_scope(SessionScanScope::Disabled);

    for name in ["u-1", "u-2", "z-starved"] {
        let ctx = session_for(&template, name);
        seed_idle_session(&worker.execution_store, &ctx, &format!("t-{name}")).await;
    }

    // Hold u-1 and u-2 so they remain Pending whenever notified urgent.
    let epoch = worker
        .claim_session_queue_owner("owner-fair")
        .await
        .unwrap();
    for (rev, name) in [(1, "u-1"), (2, "u-2")] {
        worker
            .publish_session_queue_priority(SessionQueuePriorityUpdate {
                session_id: name.into(),
                generation: 0,
                owner_id: "owner-fair".into(),
                owner_epoch: epoch,
                revision: rev,
                pending_user_count: 1,
                queue_held: false,
            })
            .await
            .unwrap();
    }

    let _du1 = reserve_client_text(&worker.execution_store, "r-u1", "u-1", "u1").await;
    let _du2 = reserve_client_text(&worker.execution_store, "r-u2", "u-2", "u2").await;
    let dz = reserve_client_text(&worker.execution_store, "r-z", "z-starved", "z").await;

    // Keep the Worker's background scanner disabled and run the real drain against an isolated
    // budget-2 state so there is zero background free progress or concurrent scheduler contention.
    let local_drain = SessionDeliveryDrainState::with_limits(
        2,
        Duration::from_millis(250),
        Duration::from_secs(5),
    );
    // Repeatedly flood urgent notifications for u-1 and u-2 while running bounded scans of 2.
    // Because at least 1 slot is reserved for cursor pagination, z-starved MUST still drain!
    for _ in 0..4 {
        local_drain.notify_session_ready("u-1");
        local_drain.notify_session_ready("u-2");
        let _ = drain_once_isolated(&worker, &local_drain).await;
        if matches!(
            worker
                .execution_store
                .delivery_receipt(&dz.delivery_id, "alice")
                .await
                .unwrap()
                .unwrap()
                .status,
            WorkerDeliveryReceiptStatus::Admitted { .. }
        ) {
            break;
        }
    }

    let status = worker
        .execution_store
        .delivery_receipt(&dz.delivery_id, "alice")
        .await
        .unwrap()
        .unwrap()
        .status;
    assert!(
        matches!(status, WorkerDeliveryReceiptStatus::Admitted { .. }),
        "z-starved must make cursor progress under continuous urgent traffic"
    );
    worker.shutdown().await.unwrap();
}
