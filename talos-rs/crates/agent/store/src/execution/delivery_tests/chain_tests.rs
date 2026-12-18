use super::*;

#[tokio::test]
async fn hop_limit_8_and_sibling_counting_prevent_fanout_and_deep_chains() {
    let (_dir, store) = open_store().await;

    for i in 0..=9 {
        seed_primary(
            &store,
            &format!("s-{i}"),
            "agent-a",
            &format!("t-{i}"),
            false,
        )
        .await;
    }

    let limits = WorkerDeliveryLimits::default();
    assert_eq!(limits.max_automatic_hops.get(), 8);

    let root = store
        .reserve_delivery(
            &client_text_req("alice", "cli-root", "s-0", "start"),
            limits,
        )
        .await
        .unwrap();
    admit_delivery_fixture(&store, &root.delivery_id, "t-0").await;

    let mut prev_id = root.delivery_id.clone();
    let mut hop7_id = String::new();
    for hop in 1..=8 {
        let next = store
            .reserve_delivery(
                &tool_text_req(
                    "alice",
                    caller(
                        &format!("s-{}", hop - 1),
                        &format!("t-{}", hop - 1),
                        "agent-a",
                    ),
                    &format!("hop-call-{hop}"),
                    WorkerDeliveryCausalOrigin::FollowUp {
                        parent_delivery_id: prev_id.clone(),
                    },
                    &format!("s-{hop}"),
                    &format!("hop-{hop}"),
                ),
                limits,
            )
            .await
            .unwrap();
        assert_eq!(next.chain_root_delivery_id, root.delivery_id);
        assert_eq!(next.parent_delivery_id.as_deref(), Some(prev_id.as_str()));
        admit_delivery_fixture(&store, &next.delivery_id, &format!("t-{hop}")).await;
        if hop == 7 {
            hop7_id = next.delivery_id.clone();
        }
        prev_id = next.delivery_id;
    }

    let ninth_req = tool_text_req(
        "alice",
        caller("s-8", "t-8", "agent-a"),
        "hop-call-9",
        WorkerDeliveryCausalOrigin::FollowUp {
            parent_delivery_id: prev_id.clone(),
        },
        "s-9",
        "hop-9",
    );
    let err = store
        .reserve_delivery(&ninth_req, limits)
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::SessionBudgetExceeded));
    assert!(store
        .pending_deliveries_for_target("s-9", "alice")
        .await
        .unwrap()
        .is_empty());

    // Replaying hop 8 at budget 8/8 still succeeds without charging an extra hop.
    let hop8_replay = store
        .reserve_delivery(
            &tool_text_req(
                "alice",
                caller("s-7", "t-7", "agent-a"),
                "hop-call-8",
                WorkerDeliveryCausalOrigin::FollowUp {
                    parent_delivery_id: hop7_id,
                },
                "s-8",
                "hop-8",
            ),
            limits,
        )
        .await
        .unwrap();
    assert_eq!(hop8_replay.delivery_id, prev_id);

    // Siblings in one FreshTurn share one chain across distinct sessions and descendants.
    seed_primary(&store, "fan-root", "agent-fan", "t-fan", false).await;
    for i in 1..=9 {
        seed_primary(
            &store,
            &format!("fan-{i}"),
            "agent-a",
            &format!("t-fan-{i}"),
            false,
        )
        .await;
    }
    let mut sibling_deliveries = Vec::new();
    for sib in 1..=5 {
        let receipt = store
            .reserve_delivery(
                &tool_text_req(
                    "alice",
                    caller("fan-root", "t-fan", "agent-fan"),
                    &format!("sib-{sib}"),
                    WorkerDeliveryCausalOrigin::FreshTurn,
                    &format!("fan-{sib}"),
                    &format!("sibling-{sib}"),
                ),
                limits,
            )
            .await
            .unwrap();
        sibling_deliveries.push(receipt);
    }

    admit_delivery_fixture(&store, &sibling_deliveries[0].delivery_id, "t-fan-1").await;
    let mut child_parent = sibling_deliveries[0].delivery_id.clone();
    for (step, from_session, from_turn, to_session, to_turn) in [
        (6, "fan-1", "t-fan-1", "fan-6", "t-fan-6"),
        (7, "fan-6", "t-fan-6", "fan-7", "t-fan-7"),
        (8, "fan-7", "t-fan-7", "fan-8", "t-fan-8"),
    ] {
        let receipt = store
            .reserve_delivery(
                &tool_text_req(
                    "alice",
                    caller(from_session, from_turn, "agent-a"),
                    &format!("desc-{step}"),
                    WorkerDeliveryCausalOrigin::FollowUp {
                        parent_delivery_id: child_parent,
                    },
                    to_session,
                    &format!("desc-{step}"),
                ),
                limits,
            )
            .await
            .unwrap();
        assert_eq!(
            receipt.chain_root_delivery_id,
            sibling_deliveries[0].delivery_id
        );
        admit_delivery_fixture(&store, &receipt.delivery_id, to_turn).await;
        child_parent = receipt.delivery_id;
    }

    let overflow_sib = store
        .reserve_delivery(
            &tool_text_req(
                "alice",
                caller("fan-root", "t-fan", "agent-fan"),
                "sib-overflow",
                WorkerDeliveryCausalOrigin::FreshTurn,
                "fan-9",
                "overflow",
            ),
            limits,
        )
        .await
        .unwrap_err();
    assert!(overflow_sib.is_code(ErrorCode::SessionBudgetExceeded));
    assert!(store
        .pending_deliveries_for_target("fan-9", "alice")
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn self_sends_and_cycles_are_rejected_without_rows_including_repeated_sibling_targets() {
    let (_dir, store) = open_store().await;
    seed_primary(&store, "s1", "agent-1", "t1", false).await;
    seed_primary(&store, "s2", "agent-2", "t2", false).await;
    seed_primary(&store, "s3", "agent-3", "t3", false).await;
    let bob_s = session_ctx("bob-s", "bob", "ws-1", "agent-b");
    seed_run(&store, &bob_s, "tb", SessionTreeIdentity::Primary, false).await;

    let limits = WorkerDeliveryLimits::default();
    let self_err = store
        .reserve_delivery(
            &tool_text_req(
                "alice",
                caller("s1", "t1", "agent-1"),
                "self-call",
                WorkerDeliveryCausalOrigin::FreshTurn,
                "s1",
                "to self",
            ),
            limits,
        )
        .await
        .unwrap_err();
    assert!(self_err.is_code(ErrorCode::InvalidRequest));
    assert_eq!(total_delivery_rows(&store).await, 0);

    let d0 = store
        .reserve_delivery(&client_text_req("alice", "c0", "s1", "start"), limits)
        .await
        .unwrap();
    admit_delivery_fixture(&store, &d0.delivery_id, "t1").await;

    let d1 = store
        .reserve_delivery(
            &tool_text_req(
                "alice",
                caller("s1", "t1", "agent-1"),
                "c1",
                WorkerDeliveryCausalOrigin::FollowUp {
                    parent_delivery_id: d0.delivery_id.clone(),
                },
                "s2",
                "step 1",
            ),
            limits,
        )
        .await
        .unwrap();
    admit_delivery_fixture(&store, &d1.delivery_id, "t2").await;

    let d2 = store
        .reserve_delivery(
            &tool_text_req(
                "alice",
                caller("s2", "t2", "agent-2"),
                "c2",
                WorkerDeliveryCausalOrigin::FollowUp {
                    parent_delivery_id: d1.delivery_id.clone(),
                },
                "s3",
                "step 2",
            ),
            limits,
        )
        .await
        .unwrap();
    admit_delivery_fixture(&store, &d2.delivery_id, "t3").await;

    for back_target in ["s1", "s2"] {
        let err = store
            .reserve_delivery(
                &tool_text_req(
                    "alice",
                    caller("s3", "t3", "agent-3"),
                    &format!("back-{back_target}"),
                    WorkerDeliveryCausalOrigin::FollowUp {
                        parent_delivery_id: d2.delivery_id.clone(),
                    },
                    back_target,
                    "cycle",
                ),
                limits,
            )
            .await
            .unwrap_err();
        assert!(err.is_code(ErrorCode::InvalidRequest));
    }

    let foreign_parent = store
        .reserve_delivery(&client_text_req("bob", "bob-c0", "bob-s", "bob"), limits)
        .await
        .unwrap();
    admit_delivery_fixture(&store, &foreign_parent.delivery_id, "tb").await;
    let forged_err = store
        .reserve_delivery(
            &tool_text_req(
                "alice",
                caller("s3", "t3", "agent-3"),
                "forged-parent",
                WorkerDeliveryCausalOrigin::FollowUp {
                    parent_delivery_id: foreign_parent.delivery_id,
                },
                "s1",
                "forged",
            ),
            limits,
        )
        .await
        .unwrap_err();
    assert!(forged_err.is_code(ErrorCode::PermissionDenied));

    let wrong_target_parent = store
        .reserve_delivery(
            &tool_text_req(
                "alice",
                caller("s3", "t3", "agent-3"),
                "wrong-parent",
                WorkerDeliveryCausalOrigin::FollowUp {
                    parent_delivery_id: d0.delivery_id.clone(),
                },
                "s2",
                "wrong parent",
            ),
            limits,
        )
        .await
        .unwrap_err();
    assert!(wrong_target_parent.is_code(ErrorCode::PermissionDenied));

    let sibling_dag = store
        .reserve_delivery(
            &tool_text_req(
                "alice",
                caller("s1", "t1", "agent-1"),
                "c1-sib",
                WorkerDeliveryCausalOrigin::FollowUp {
                    parent_delivery_id: d0.delivery_id,
                },
                "s3",
                "sibling branch",
            ),
            limits,
        )
        .await
        .unwrap_err();
    assert!(sibling_dag.is_code(ErrorCode::InvalidRequest));
}

#[tokio::test]
async fn followup_requires_admitted_parent_in_caller_turn_and_blocks_fresh_turn_bypass() {
    let (_dir, store) = open_store().await;
    let s1_ctx = seed_primary(&store, "s1", "agent-1", "t1", false).await;
    seed_primary(&store, "s2", "agent-2", "t2", true).await;
    let limits = WorkerDeliveryLimits::default();

    let d_pending = store
        .reserve_delivery(
            &client_text_req("alice", "cli-pend", "s1", "pending"),
            limits,
        )
        .await
        .unwrap();
    let d_rejected = store
        .reserve_delivery(
            &client_text_req("alice", "cli-rej", "s1", "rejected"),
            limits,
        )
        .await
        .unwrap();
    reject_delivery_fixture(&store, &d_rejected.delivery_id, "cancelled").await;

    for (key, parent_id) in [
        ("pend-parent", d_pending.delivery_id.clone()),
        ("rej-parent", d_rejected.delivery_id.clone()),
    ] {
        let err = store
            .reserve_delivery(
                &tool_text_req(
                    "alice",
                    caller("s1", "t1", "agent-1"),
                    key,
                    WorkerDeliveryCausalOrigin::FollowUp {
                        parent_delivery_id: parent_id,
                    },
                    "s2",
                    "should fail",
                ),
                limits,
            )
            .await
            .unwrap_err();
        assert_eq!(
            err.error_code(),
            if key == "pend-parent" {
                ErrorCode::PermissionDenied
            } else {
                ErrorCode::InvalidRequest
            }
        );
    }

    admit_delivery_fixture(&store, &d_pending.delivery_id, "t1").await;

    // FreshTurn cannot bypass causal budget/cycles on a Turn admitted from a delivery.
    let bypass_err = store
        .reserve_delivery(
            &tool_text_req(
                "alice",
                caller("s1", "t1", "agent-1"),
                "fresh-bypass",
                WorkerDeliveryCausalOrigin::FreshTurn,
                "s2",
                "bypass",
            ),
            limits,
        )
        .await
        .unwrap_err();
    assert!(bypass_err.is_code(ErrorCode::PermissionDenied));
    assert_eq!(total_delivery_rows(&store).await, 0);

    // Wrong Turn on the same Session cannot reuse t1's admitted delivery as FollowUp parent.
    finish_turn(&store, &s1_ctx, "t1", 2, vec![]).await;
    seed_run(
        &store,
        &s1_ctx,
        "t1-next",
        SessionTreeIdentity::Primary,
        false,
    )
    .await;
    let wrong_turn_err = store
        .reserve_delivery(
            &tool_text_req(
                "alice",
                caller("s1", "t1-next", "agent-1"),
                "wrong-turn",
                WorkerDeliveryCausalOrigin::FollowUp {
                    parent_delivery_id: d_pending.delivery_id.clone(),
                },
                "s2",
                "wrong turn",
            ),
            limits,
        )
        .await
        .unwrap_err();
    assert!(wrong_turn_err.is_code(ErrorCode::PermissionDenied));

    // A separate non-delivery Turn on s1 may still originate FreshTurn.
    store
        .reserve_delivery(
            &tool_text_req(
                "alice",
                caller("s1", "t1-next", "agent-1"),
                "ok-fresh",
                WorkerDeliveryCausalOrigin::FreshTurn,
                "s2",
                "fresh ok",
            ),
            limits,
        )
        .await
        .unwrap();

    // Clearing caller Session increments generation, invalidating older generation parents.
    finish_turn(&store, &s1_ctx, "t1-next", 2, vec![]).await;
    store.clear(&s1_ctx, 0).await.unwrap();
    seed_run(
        &store,
        &s1_ctx,
        "t1-gen1",
        SessionTreeIdentity::Primary,
        false,
    )
    .await;
    let stale_gen_err = store
        .reserve_delivery(
            &tool_text_req(
                "alice",
                caller("s1", "t1-gen1", "agent-1"),
                "stale-gen",
                WorkerDeliveryCausalOrigin::FollowUp {
                    parent_delivery_id: d_pending.delivery_id,
                },
                "s2",
                "stale gen",
            ),
            limits,
        )
        .await
        .unwrap_err();
    assert!(stale_gen_err.is_code(ErrorCode::InvalidRequest));
}
