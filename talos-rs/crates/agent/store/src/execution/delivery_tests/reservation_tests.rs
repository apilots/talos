use std::sync::Arc;
use tokio::sync::Barrier;

use super::*;

#[tokio::test]
async fn concurrent_100_identical_requests_create_one_reservation_and_charge_chain_once() {
    let (_dir, store) = open_store().await;
    let store = Arc::new(store);
    seed_primary(&store, "caller", "agent-a", "t-caller", false).await;
    seed_primary(&store, "target", "agent-b", "t-target", true).await;

    let barrier = Arc::new(Barrier::new(100));
    let mut handles = Vec::with_capacity(100);
    for _ in 0..100 {
        let store = store.clone();
        let barrier = barrier.clone();
        handles.push(tokio::spawn(async move {
            let req = tool_text_req(
                "alice",
                caller("caller", "t-caller", "agent-a"),
                "call-1",
                WorkerDeliveryCausalOrigin::FreshTurn,
                "target",
                "hello across workspace",
            );
            barrier.wait().await;
            store
                .reserve_delivery(&req, WorkerDeliveryLimits::default())
                .await
        }));
    }
    let mut receipts = Vec::with_capacity(100);
    for handle in handles {
        receipts.push(handle.await.unwrap().unwrap());
    }
    let first = &receipts[0];
    assert_ne!(first.delivery_id, first.message_id);
    assert!(uuid::Uuid::parse_str(&first.delivery_id).is_ok());
    assert!(uuid::Uuid::parse_str(&first.message_id).is_ok());
    assert_eq!(first.status, WorkerDeliveryReceiptStatus::Pending);
    assert_eq!(
        first.author,
        WorkerDeliveryAuthor::Agent {
            agent_id: "agent-a".into()
        }
    );
    for receipt in &receipts {
        assert_eq!(receipt, first);
    }
    assert_eq!(total_delivery_rows(&store).await, 1);
    let record = store
        .delivery_record(&first.delivery_id, "alice")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(record.chain_hop_count, 1);
    assert_eq!(record.text, "hello across workspace");

    let client_barrier = Arc::new(Barrier::new(100));
    let mut client_handles = Vec::with_capacity(100);
    for _ in 0..100 {
        let store = store.clone();
        let barrier = client_barrier.clone();
        client_handles.push(tokio::spawn(async move {
            let req = client_text_req("alice", "cli-req-1", "target", "from client");
            barrier.wait().await;
            store
                .reserve_delivery(&req, WorkerDeliveryLimits::default())
                .await
        }));
    }
    let mut client_receipts = Vec::with_capacity(100);
    for handle in client_handles {
        client_receipts.push(handle.await.unwrap().unwrap());
    }
    let client_first = &client_receipts[0];
    assert_ne!(client_first.delivery_id, client_first.message_id);
    assert!(client_first.fifo_seq > first.fifo_seq);
    assert_eq!(
        client_first.author,
        WorkerDeliveryAuthor::User {
            user_id: "alice".into()
        }
    );
    for receipt in &client_receipts {
        assert_eq!(receipt, client_first);
    }
    assert_eq!(total_delivery_rows(&store).await, 2);
}

#[tokio::test]
async fn restart_preserves_fifo_receipts_and_replay_even_after_caller_turn_ends() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("worker.sqlite");
    let store = WorkerExecutionStore::open(&db_path).await.unwrap();

    let caller_ctx = seed_primary(&store, "caller", "agent-a", "t-caller", false).await;
    let target_ctx = seed_primary(&store, "target", "agent-b", "t-target", true).await;

    let req1 = client_text_req("alice", "cli-1", "target", "first message");
    let r1 = store
        .reserve_delivery(&req1, WorkerDeliveryLimits::default())
        .await
        .unwrap();
    assert_eq!(r1.authorized_after_event_seq, 3);

    let req2 = tool_text_req(
        "alice",
        caller("caller", "t-caller", "agent-a"),
        "call-2",
        WorkerDeliveryCausalOrigin::FreshTurn,
        "target",
        "second message",
    );
    let r2 = store
        .reserve_delivery(&req2, WorkerDeliveryLimits::default())
        .await
        .unwrap();
    assert!(r2.fifo_seq > r1.fifo_seq);

    finish_turn(&store, &caller_ctx, "t-caller", 2, vec![]).await;
    seed_run(
        &store,
        &caller_ctx,
        "t-caller-2",
        SessionTreeIdentity::Primary,
        false,
    )
    .await;
    seed_run(
        &store,
        &target_ctx,
        "t-target-2",
        SessionTreeIdentity::Primary,
        true,
    )
    .await;
    store.pool.close().await;

    let reopened = WorkerExecutionStore::open(&db_path).await.unwrap();
    let r2_replayed = reopened
        .reserve_delivery(&req2, WorkerDeliveryLimits::default())
        .await
        .unwrap();
    assert_eq!(r2_replayed, r2);
    assert_eq!(r2_replayed.authorized_after_event_seq, 3);

    let r1_replayed = reopened
        .reserve_delivery(&req1, WorkerDeliveryLimits::default())
        .await
        .unwrap();
    assert_eq!(r1_replayed, r1);

    let pending = reopened
        .pending_deliveries_for_target("target", "alice")
        .await
        .unwrap();
    assert_eq!(pending, vec![r1.clone(), r2]);
    assert!(reopened
        .pending_deliveries_for_target("target", "bob")
        .await
        .unwrap()
        .is_empty());
    assert!(reopened
        .delivery_receipt(&r1.delivery_id, "bob")
        .await
        .unwrap()
        .is_none());
    assert_eq!(
        reopened
            .delivery_receipt(&r1.delivery_id, "alice")
            .await
            .unwrap(),
        Some(r1)
    );
}

#[tokio::test]
async fn idempotency_conflicts_reject_changed_fingerprints_without_mutation() {
    let (_dir, store) = open_store().await;
    seed_primary(&store, "caller", "agent-a", "t-caller", false).await;
    seed_primary(&store, "target-a", "agent-b", "t-a", true).await;
    seed_primary(&store, "target-b", "agent-c", "t-b", true).await;

    let base_client = client_text_req("alice", "k-client", "target-a", "hello");
    let receipt = store
        .reserve_delivery(&base_client, WorkerDeliveryLimits::default())
        .await
        .unwrap();

    for conflicting in [
        client_text_req("alice", "k-client", "target-a", "changed"),
        client_text_req("alice", "k-client", "target-b", "hello"),
        WorkerDeliveryReservationRequest {
            authorization_boundary: Some(WorkerDeliveryBoundary {
                target_generation: 0,
                event_offset: 1,
            }),
            ..base_client.clone()
        },
        forward_req(
            base_client.requester.clone(),
            "target-a",
            "target-a",
            "t-a",
            "seed-input-t-a",
        ),
    ] {
        let err = store
            .reserve_delivery(&conflicting, WorkerDeliveryLimits::default())
            .await
            .unwrap_err();
        assert!(err.is_code(ErrorCode::IdempotencyConflict));
    }

    let base_tool = tool_text_req(
        "alice",
        caller("caller", "t-caller", "agent-a"),
        "k-tool",
        WorkerDeliveryCausalOrigin::FreshTurn,
        "target-a",
        "tool msg",
    );
    store
        .reserve_delivery(&base_tool, WorkerDeliveryLimits::default())
        .await
        .unwrap();

    for conflicting in [
        tool_text_req(
            "alice",
            caller("caller", "t-caller", "agent-a"),
            "k-tool",
            WorkerDeliveryCausalOrigin::FreshTurn,
            "target-a",
            "tool msg edited",
        ),
        tool_text_req(
            "alice",
            caller("caller", "t-caller", "agent-other"),
            "k-tool",
            WorkerDeliveryCausalOrigin::FreshTurn,
            "target-a",
            "tool msg",
        ),
        tool_text_req(
            "alice",
            caller("caller", "t-caller", "agent-a"),
            "k-tool",
            WorkerDeliveryCausalOrigin::FollowUp {
                parent_delivery_id: receipt.delivery_id,
            },
            "target-a",
            "tool msg",
        ),
    ] {
        let err = store
            .reserve_delivery(&conflicting, WorkerDeliveryLimits::default())
            .await
            .unwrap_err();
        assert!(err.is_code(ErrorCode::IdempotencyConflict));
    }

    assert_eq!(total_delivery_rows(&store).await, 2);
}

#[tokio::test]
async fn pending_capacity_32_per_target_enforced_and_replay_allowed_at_limit() {
    let (_dir, store) = open_store().await;
    seed_primary(&store, "target-1", "agent-a", "t1", true).await;
    seed_primary(&store, "target-2", "agent-b", "t2", true).await;

    let limits = WorkerDeliveryLimits::default();
    assert_eq!(limits.max_pending_per_target.get(), 32);

    let mut receipts = Vec::new();
    for i in 0..32 {
        let req = client_text_req(
            "alice",
            &format!("req-{i}"),
            "target-1",
            &format!("msg-{i}"),
        );
        receipts.push(store.reserve_delivery(&req, limits).await.unwrap());
    }
    for pair in receipts.windows(2) {
        assert!(pair[0].fifo_seq < pair[1].fifo_seq);
    }

    let overflow = client_text_req("alice", "req-32", "target-1", "overflow");
    let err = store.reserve_delivery(&overflow, limits).await.unwrap_err();
    assert!(err.is_code(ErrorCode::MessageQueueFull));
    assert_eq!(
        store
            .pending_deliveries_for_target("target-1", "alice")
            .await
            .unwrap()
            .len(),
        32
    );

    let replayed = store
        .reserve_delivery(
            &client_text_req("alice", "req-0", "target-1", "msg-0"),
            limits,
        )
        .await
        .unwrap();
    assert_eq!(replayed, receipts[0]);

    store
        .reserve_delivery(
            &client_text_req("alice", "req-other", "target-2", "ok"),
            limits,
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn low_config_limits_enforce_custom_pending_and_hop_caps() {
    let (_dir, store) = open_store().await;
    for i in 0..=6 {
        seed_primary(
            &store,
            &format!("s-{i}"),
            "agent-a",
            &format!("t-{i}"),
            false,
        )
        .await;
    }
    let limits = low_limits(2, 2);

    let d0 = store
        .reserve_delivery(&client_text_req("alice", "c0", "s-0", "m0"), limits)
        .await
        .unwrap();
    let d0_second = store
        .reserve_delivery(&client_text_req("alice", "c1", "s-0", "m1"), limits)
        .await
        .unwrap();
    let q_err = store
        .reserve_delivery(&client_text_req("alice", "c2", "s-0", "m2"), limits)
        .await
        .unwrap_err();
    assert!(q_err.is_code(ErrorCode::MessageQueueFull));
    assert_eq!(
        store
            .reserve_delivery(&client_text_req("alice", "c0", "s-0", "m0"), limits)
            .await
            .unwrap(),
        d0
    );
    assert_ne!(d0.delivery_id, d0_second.delivery_id);

    admit_delivery_fixture(&store, &d0.delivery_id, "t-0").await;
    let hop1 = store
        .reserve_delivery(
            &tool_text_req(
                "alice",
                caller("s-0", "t-0", "agent-a"),
                "h1",
                WorkerDeliveryCausalOrigin::FollowUp {
                    parent_delivery_id: d0.delivery_id,
                },
                "s-1",
                "hop1",
            ),
            limits,
        )
        .await
        .unwrap();
    admit_delivery_fixture(&store, &hop1.delivery_id, "t-1").await;
    let hop2 = store
        .reserve_delivery(
            &tool_text_req(
                "alice",
                caller("s-1", "t-1", "agent-a"),
                "h2",
                WorkerDeliveryCausalOrigin::FollowUp {
                    parent_delivery_id: hop1.delivery_id,
                },
                "s-2",
                "hop2",
            ),
            limits,
        )
        .await
        .unwrap();
    admit_delivery_fixture(&store, &hop2.delivery_id, "t-2").await;
    let hop3_err = store
        .reserve_delivery(
            &tool_text_req(
                "alice",
                caller("s-2", "t-2", "agent-a"),
                "h3",
                WorkerDeliveryCausalOrigin::FollowUp {
                    parent_delivery_id: hop2.delivery_id,
                },
                "s-3",
                "hop3",
            ),
            limits,
        )
        .await
        .unwrap_err();
    assert!(hop3_err.is_code(ErrorCode::SessionBudgetExceeded));

    // FreshTurn sibling budget also honors low max_automatic_hops = 2.
    for sib in 1..=2 {
        store
            .reserve_delivery(
                &tool_text_req(
                    "alice",
                    caller("s-3", "t-3", "agent-a"),
                    &format!("f-{sib}"),
                    WorkerDeliveryCausalOrigin::FreshTurn,
                    &format!("s-{}", sib + 3),
                    &format!("sib-{sib}"),
                ),
                limits,
            )
            .await
            .unwrap();
    }
    let sib3_err = store
        .reserve_delivery(
            &tool_text_req(
                "alice",
                caller("s-3", "t-3", "agent-a"),
                "f-3",
                WorkerDeliveryCausalOrigin::FreshTurn,
                "s-6",
                "sib-3",
            ),
            limits,
        )
        .await
        .unwrap_err();
    assert!(sib3_err.is_code(ErrorCode::SessionBudgetExceeded));
}

#[tokio::test]
async fn validation_rejects_empty_or_invalid_boundaries_without_persisting() {
    let (_dir, store) = open_store().await;
    seed_primary(&store, "target", "agent-a", "t-tgt", true).await;

    for bad_req in [
        client_text_req("alice", "k1", "target", "   "),
        client_text_req("alice", " ", "target", "hello"),
        client_text_req("alice", "k2", "", "hello"),
        WorkerDeliveryReservationRequest {
            authorization_boundary: Some(WorkerDeliveryBoundary {
                target_generation: 0,
                event_offset: -1,
            }),
            ..client_text_req("alice", "k3", "target", "hello")
        },
        WorkerDeliveryReservationRequest {
            authorization_boundary: Some(WorkerDeliveryBoundary {
                target_generation: 0,
                event_offset: 99,
            }),
            ..client_text_req("alice", "k4", "target", "hello")
        },
    ] {
        let err = store
            .reserve_delivery(&bad_req, WorkerDeliveryLimits::default())
            .await
            .unwrap_err();
        assert!(err.is_code(ErrorCode::InvalidRequest));
    }
    assert_eq!(total_delivery_rows(&store).await, 0);
}
