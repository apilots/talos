use super::*;
use agent_protocol::{
    AgentContext, AgentExecutionCommand, AgentRunIntent, AgentRunParams,
    SessionQueueOwnerReconcile, SessionQueuePriorityEntry, SessionQueuePriorityUpdate,
};
use talos_types::AutomationTurnOrigin;

fn prepared_ctx() -> WorkerDeliveryPreparedContext {
    WorkerDeliveryPreparedContext {
        history_cursor: None,
        project_id: Some("proj-1".into()),
        working_directory: None,
        environment: None,
        model: None,
        model_selection: ModelSelection::without_reasoning(ModelRef {
            provider: "test".into(),
            id: "test".into(),
        }),
        permission_mode: None,
    }
}

fn client_text_request(
    user_id: &str,
    client_request_id: &str,
    target_session_id: &str,
    text: &str,
) -> WorkerDeliveryReservationRequest {
    WorkerDeliveryReservationRequest {
        requester: WorkerDeliveryRequester::Client {
            user_id: user_id.into(),
            client_request_id: client_request_id.into(),
        },
        target_session_id: target_session_id.into(),
        input: WorkerDeliveryInput::Text { text: text.into() },
        authorization_boundary: None,
    }
}

fn run_command_with_origin(
    ctx: &AgentSessionContext,
    turn_id: &str,
    message_id: &str,
    text: &str,
    origin: Option<AutomationTurnOrigin>,
) -> AgentExecutionCommand {
    AgentExecutionCommand::Run {
        params: Box::new(AgentRunParams {
            subagent_limit: None,
            command: None,
            automation_origin: origin,
            delivery_input: None,
            context: AgentContext {
                tree_identity: SessionTreeIdentity::Primary,
                history_cursor: None,
                session: ctx.clone(),
                turn_id: turn_id.into(),
                project_id: Some("proj-1".into()),
                working_directory: None,
                environment: None,
                model: None,
                model_selection: ModelSelection::without_reasoning(ModelRef {
                    provider: "test".into(),
                    id: "test".into(),
                }),
                permission_mode: None,
            },
            input: make_message(
                turn_id,
                message_id,
                AgentMessageRole::User,
                vec![AgentMessageBlockContent::UserContent(
                    talos_agent_api::AgentUserContent::Text { text: text.into() },
                )],
            ),
            intent: AgentRunIntent::Start,
        }),
    }
}

fn initial_events(identity: &AgentTurnRef, message: &AgentMessage) -> Vec<AgentEvent> {
    let mut started = event(1, AgentEventPayload::TurnStarted(AgentTurnStarted {}));
    started.identity = identity.clone();
    let mut completed = event(2, AgentEventPayload::MessageCompleted(message.clone()));
    completed.identity = identity.clone();
    vec![started, completed]
}

#[tokio::test]
async fn priority_order_enforced_in_admit_transaction_including_after_async_preparation() {
    let (_dir, store) = open_store().await;
    let target = seed_primary(&store, "target-prio", "agent-a", "t-seed", true).await;

    // 1. Reserve two deliveries D1, D2 in FIFO order.
    let d1 = store
        .reserve_delivery(
            &client_text_request("alice", "req-1", "target-prio", "first delivery"),
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();
    let d2 = store
        .reserve_delivery(
            &client_text_request("alice", "req-2", "target-prio", "second delivery"),
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();
    assert!(d1.fifo_seq < d2.fifo_seq);

    // Prepare D2 directly to simulate a race where D2 attempts admission ahead of D1.
    let WorkerDeliveryPreparationOutcome::Ready(prep_d2) = store
        .prepare_delivery_admission(&d2.delivery_id, "alice", true, false, Ok(prepared_ctx()))
        .await
        .unwrap()
    else {
        panic!("expected D2 Ready");
    };
    let d2_params = prep_d2.canonical_run_params();
    let d2_turn = AgentTurnRef::new("target-prio", &prep_d2.turn_id);
    let d2_cmd = AgentExecutionCommand::Run {
        params: Box::new(d2_params.clone()),
    };
    let err = store
        .admit(
            &target,
            &d2_cmd,
            initial_events(&d2_turn, &d2_params.input),
            &checkpoint(2),
        )
        .await
        .unwrap_err();
    assert_eq!(err.error_code(), ErrorCode::Conflict);

    // 2. Automation (Loop and Goal) prepared before/after delivery is rejected by pending D1.
    for (turn_id, origin) in [
        (
            "t-loop",
            AutomationTurnOrigin::Loop {
                loop_id: "loop-1".into(),
                occurrence_id: "occ-1".into(),
                config_revision: 1,
            },
        ),
        (
            "t-goal",
            AutomationTurnOrigin::Goal {
                goal_id: "goal-1".into(),
                objective_revision: 1,
            },
        ),
    ] {
        let cmd = run_command_with_origin(
            &target,
            turn_id,
            &format!("msg-{turn_id}"),
            "auto",
            Some(origin),
        );
        let AgentExecutionCommand::Run { params } = &cmd else {
            unreachable!()
        };
        let identity = AgentTurnRef::new("target-prio", turn_id);
        let err = store
            .admit(
                &target,
                &cmd,
                initial_events(&identity, &params.input),
                &checkpoint(2),
            )
            .await
            .unwrap_err();
        assert_eq!(err.error_code(), ErrorCode::Conflict);
    }

    // 3. Claim Worker-allocated epoch and publish User priority marker -> blocks D1 preparation AND admission!
    let owner1_epoch = store.claim_session_queue_owner("owner-1").await.unwrap();
    let unblocked = store
        .publish_session_queue_priority(&SessionQueuePriorityUpdate {
            session_id: "target-prio".into(),
            generation: 0,
            owner_id: "owner-1".into(),
            owner_epoch: owner1_epoch,
            revision: 1,
            pending_user_count: 1,
            queue_held: false,
        })
        .await
        .unwrap();
    assert!(!unblocked);
    assert_eq!(
        store
            .session_queue_priority_state("target-prio", "owner-1")
            .await
            .unwrap()
            .unwrap()
            .pending_user_count,
        1
    );

    let d1_blocked = store
        .prepare_delivery_admission(&d1.delivery_id, "alice", true, false, Ok(prepared_ctx()))
        .await
        .unwrap();
    assert!(matches!(
        d1_blocked,
        WorkerDeliveryPreparationOutcome::Pending(_)
    ));

    // User turn itself is NOT blocked by the User priority marker or pending deliveries!
    let user_cmd = run_command_with_origin(&target, "t-user", "msg-user", "human wins", None);
    let AgentExecutionCommand::Run { params } = &user_cmd else {
        unreachable!()
    };
    let user_identity = AgentTurnRef::new("target-prio", "t-user");
    store
        .admit(
            &target,
            &user_cmd,
            initial_events(&user_identity, &params.input),
            &checkpoint(2),
        )
        .await
        .unwrap();
    finish_turn(&store, &target, "t-user", 3, vec![]).await;

    // 4. Release User priority -> D1 prepares Ready and admits cleanly!
    let unblocked = store
        .publish_session_queue_priority(&SessionQueuePriorityUpdate {
            session_id: "target-prio".into(),
            generation: 0,
            owner_id: "owner-1".into(),
            owner_epoch: owner1_epoch,
            revision: 2,
            pending_user_count: 0,
            queue_held: false,
        })
        .await
        .unwrap();
    assert!(unblocked);

    let WorkerDeliveryPreparationOutcome::Ready(prep_d1) = store
        .prepare_delivery_admission(&d1.delivery_id, "alice", true, false, Ok(prepared_ctx()))
        .await
        .unwrap()
    else {
        panic!("expected D1 Ready");
    };
    let d1_params = prep_d1.canonical_run_params();
    let d1_turn = AgentTurnRef::new("target-prio", &prep_d1.turn_id);
    let d1_cmd = AgentExecutionCommand::Run {
        params: Box::new(d1_params.clone()),
    };
    store
        .admit(
            &target,
            &d1_cmd,
            initial_events(&d1_turn, &d1_params.input),
            &checkpoint(2),
        )
        .await
        .unwrap();
    finish_turn(&store, &target, &prep_d1.turn_id, 3, vec![]).await;

    // 5. Now D2 is FIFO head -> admits cleanly!
    store
        .admit(
            &target,
            &d2_cmd,
            initial_events(&d2_turn, &d2_params.input),
            &checkpoint(2),
        )
        .await
        .unwrap();
    finish_turn(&store, &target, &prep_d2.turn_id, 3, vec![]).await;

    // 6. With no pending deliveries and no User priority, Goal now admits cleanly!
    let goal_cmd = run_command_with_origin(
        &target,
        "t-goal-ok",
        "msg-goal-ok",
        "goal proceeds",
        Some(AutomationTurnOrigin::Goal {
            goal_id: "goal-1".into(),
            objective_revision: 1,
        }),
    );
    let AgentExecutionCommand::Run { params } = &goal_cmd else {
        unreachable!()
    };
    let goal_identity = AgentTurnRef::new("target-prio", "t-goal-ok");
    store
        .admit(
            &target,
            &goal_cmd,
            initial_events(&goal_identity, &params.input),
            &checkpoint(2),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn owner_epoch_unresolved_fail_closed_and_reconnect_reconciles_abandoned_markers() {
    let (_dir, store) = open_store().await;
    seed_primary(&store, "sess-a", "agent-a", "t-seed-a", true).await;
    seed_primary(&store, "sess-b", "agent-a", "t-seed-b", true).await;

    let d1 = store
        .reserve_delivery(
            &client_text_request("alice", "req-a", "sess-a", "delivery a"),
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();
    let d2 = store
        .reserve_delivery(
            &client_text_request("alice", "req-b", "sess-b", "delivery b"),
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();

    // Owner 1 claims epoch and publishes hold on sess-a and user priority on sess-b.
    let epoch1 = store.claim_session_queue_owner("owner-1").await.unwrap();
    store
        .publish_session_queue_priority(&SessionQueuePriorityUpdate {
            session_id: "sess-a".into(),
            generation: 0,
            owner_id: "owner-1".into(),
            owner_epoch: epoch1,
            revision: 1,
            pending_user_count: 0,
            queue_held: true,
        })
        .await
        .unwrap();
    store
        .publish_session_queue_priority(&SessionQueuePriorityUpdate {
            session_id: "sess-b".into(),
            generation: 0,
            owner_id: "owner-1".into(),
            owner_epoch: epoch1,
            revision: 2,
            pending_user_count: 2,
            queue_held: false,
        })
        .await
        .unwrap();

    // Unclaimed owner cannot publish.
    let err = store
        .publish_session_queue_priority(&SessionQueuePriorityUpdate {
            session_id: "sess-a".into(),
            generation: 0,
            owner_id: "owner-unclaimed".into(),
            owner_epoch: 1,
            revision: 1,
            pending_user_count: 0,
            queue_held: false,
        })
        .await
        .unwrap_err();
    assert_eq!(err.error_code(), ErrorCode::Conflict);

    // Stale revision under the same epoch cannot clear a newer priority!
    let err = store
        .publish_session_queue_priority(&SessionQueuePriorityUpdate {
            session_id: "sess-b".into(),
            generation: 0,
            owner_id: "owner-1".into(),
            owner_epoch: epoch1,
            revision: 1,
            pending_user_count: 0,
            queue_held: false,
        })
        .await
        .unwrap_err();
    assert_eq!(err.error_code(), ErrorCode::Conflict);
    assert_eq!(
        store
            .session_queue_priority_state("sess-b", "owner-1")
            .await
            .unwrap()
            .unwrap()
            .pending_user_count,
        2
    );

    // Disconnect -> fail-closed unresolved blocks automatic admission.
    store.mark_queue_owner_unresolved("owner-1").await.unwrap();
    assert!(matches!(
        store
            .prepare_delivery_admission(&d1.delivery_id, "alice", true, false, Ok(prepared_ctx()))
            .await
            .unwrap(),
        WorkerDeliveryPreparationOutcome::Pending(_)
    ));
    // Publishing without reconciling while unresolved fails.
    let err = store
        .publish_session_queue_priority(&SessionQueuePriorityUpdate {
            session_id: "sess-a".into(),
            generation: 0,
            owner_id: "owner-1".into(),
            owner_epoch: epoch1,
            revision: 3,
            pending_user_count: 0,
            queue_held: false,
        })
        .await
        .unwrap_err();
    assert_eq!(err.error_code(), ErrorCode::Conflict);

    // Owner 1 reconnects: claims a strictly higher durable monotonic epoch from Worker.
    let epoch2 = store.claim_session_queue_owner("owner-1").await.unwrap();
    assert!(epoch2 > epoch1);

    // Stale epoch reconciliation is rejected.
    let err = store
        .reconcile_session_queue_owner(&SessionQueueOwnerReconcile {
            owner_id: "owner-1".into(),
            owner_epoch: epoch1,
            revision: 1,
            entries: vec![],
        })
        .await
        .unwrap_err();
    assert_eq!(err.error_code(), ErrorCode::Conflict);

    // Real owner reconciles at epoch2: sess-a's hold is abandoned (absent), sess-b still has 1 user msg.
    let unblocked = store
        .reconcile_session_queue_owner(&SessionQueueOwnerReconcile {
            owner_id: "owner-1".into(),
            owner_epoch: epoch2,
            revision: 1,
            entries: vec![SessionQueuePriorityEntry {
                session_id: "sess-b".into(),
                generation: 0,
                pending_user_count: 1,
                queue_held: false,
            }],
        })
        .await
        .unwrap();
    assert_eq!(unblocked, vec!["sess-a".to_owned()]);

    // Stale release with old epoch1 is rejected and does NOT clear epoch2 markers!
    let err = store
        .release_session_queue_owner("owner-1", epoch1)
        .await
        .unwrap_err();
    assert_eq!(err.error_code(), ErrorCode::Conflict);

    // sess-a is now unblocked (Ready); sess-b remains blocked (Pending).
    assert!(matches!(
        store
            .prepare_delivery_admission(&d1.delivery_id, "alice", true, false, Ok(prepared_ctx()))
            .await
            .unwrap(),
        WorkerDeliveryPreparationOutcome::Ready(_)
    ));
    assert!(matches!(
        store
            .prepare_delivery_admission(&d2.delivery_id, "alice", true, false, Ok(prepared_ctx()))
            .await
            .unwrap(),
        WorkerDeliveryPreparationOutcome::Pending(_)
    ));
}

#[tokio::test]
async fn multi_owner_reconcile_and_release_preserve_unrelated_live_priorities_and_monotonic_restart(
) {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("execution.sqlite");
    let store = WorkerExecutionStore::open(&db_path).await.unwrap();
    seed_primary(&store, "sess-1", "agent-a", "t-1", true).await;
    seed_primary(&store, "sess-2", "agent-a", "t-2", true).await;

    let d1 = store
        .reserve_delivery(
            &client_text_request("alice", "req-1", "sess-1", "d1"),
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();

    // Owner A (live personal process 1) holds User priority on sess-1.
    let epoch_a = store.claim_session_queue_owner("personal-a").await.unwrap();
    store
        .publish_session_queue_priority(&SessionQueuePriorityUpdate {
            session_id: "sess-1".into(),
            generation: 0,
            owner_id: "personal-a".into(),
            owner_epoch: epoch_a,
            revision: 1,
            pending_user_count: 1,
            queue_held: false,
        })
        .await
        .unwrap();

    // Owner B (live personal process 2) claims its own epoch and reconciles an empty snapshot.
    let epoch_b = store.claim_session_queue_owner("personal-b").await.unwrap();
    assert!(epoch_b > epoch_a);
    let unblocked = store
        .reconcile_session_queue_owner(&SessionQueueOwnerReconcile {
            owner_id: "personal-b".into(),
            owner_epoch: epoch_b,
            revision: 1,
            entries: vec![],
        })
        .await
        .unwrap();
    assert!(unblocked.is_empty());

    // Owner A's live priority on sess-1 MUST still block d1!
    assert!(matches!(
        store
            .prepare_delivery_admission(&d1.delivery_id, "alice", true, false, Ok(prepared_ctx()))
            .await
            .unwrap(),
        WorkerDeliveryPreparationOutcome::Pending(_)
    ));

    // Owner B releasing cleanly MUST NOT clear Owner A's priority on sess-1!
    let unblocked = store
        .release_session_queue_owner("personal-b", epoch_b)
        .await
        .unwrap();
    assert!(unblocked.is_empty());
    assert!(matches!(
        store
            .prepare_delivery_admission(&d1.delivery_id, "alice", true, false, Ok(prepared_ctx()))
            .await
            .unwrap(),
        WorkerDeliveryPreparationOutcome::Pending(_)
    ));

    // Stable owner restart across store reopen + exclusive maintenance clear keeps monotonic epoch!
    drop(store);
    let reopened = WorkerExecutionStore::open(&db_path).await.unwrap();
    reopened.clear_abandoned_queue_owners().await.unwrap();
    let epoch_a_restarted = reopened
        .claim_session_queue_owner("personal-a")
        .await
        .unwrap();
    assert!(epoch_a_restarted > epoch_b);
    reopened
        .reconcile_session_queue_owner(&SessionQueueOwnerReconcile {
            owner_id: "personal-a".into(),
            owner_epoch: epoch_a_restarted,
            revision: 1,
            entries: vec![],
        })
        .await
        .unwrap();
    // Now sess-1 is unblocked after clean restart!
    assert!(matches!(
        reopened
            .prepare_delivery_admission(&d1.delivery_id, "alice", true, false, Ok(prepared_ctx()))
            .await
            .unwrap(),
        WorkerDeliveryPreparationOutcome::Ready(_)
    ));
}

#[tokio::test]
async fn bounded_pending_delivery_head_scan_paginates_without_starvation() {
    let (_dir, store) = open_store().await;
    for name in ["s-1", "s-2", "s-3", "s-4", "s-5"] {
        seed_primary(&store, name, "agent-a", &format!("t-{name}"), true).await;
        // Two deliveries per session: scan must return only the FIFO head for each session.
        store
            .reserve_delivery(
                &client_text_request("alice", &format!("r1-{name}"), name, "first"),
                WorkerDeliveryLimits::default(),
            )
            .await
            .unwrap();
        store
            .reserve_delivery(
                &client_text_request("alice", &format!("r2-{name}"), name, "second"),
                WorkerDeliveryLimits::default(),
            )
            .await
            .unwrap();
    }

    let page1 = store.list_pending_delivery_heads(2, None).await.unwrap();
    assert_eq!(page1.len(), 2);
    assert_eq!(page1[0].target_session_id, "s-1");
    assert_eq!(page1[1].target_session_id, "s-2");

    let page2 = store
        .list_pending_delivery_heads(2, Some(&page1[1].target_session_id))
        .await
        .unwrap();
    assert_eq!(page2.len(), 2);
    assert_eq!(page2[0].target_session_id, "s-3");
    assert_eq!(page2[1].target_session_id, "s-4");

    let page3 = store
        .list_pending_delivery_heads(2, Some(&page2[1].target_session_id))
        .await
        .unwrap();
    assert_eq!(page3.len(), 1);
    assert_eq!(page3[0].target_session_id, "s-5");
}

#[tokio::test]
async fn unresolved_owner_blocks_only_its_own_sessions_without_wedging_unrelated_sessions() {
    let (_dir, store) = open_store().await;
    seed_primary(&store, "sess-owned", "agent-a", "t-owned", true).await;
    seed_primary(&store, "sess-other", "agent-a", "t-other", true).await;

    let d_owned = store
        .reserve_delivery(
            &client_text_request("alice", "req-owned", "sess-owned", "owned"),
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();
    let d_other = store
        .reserve_delivery(
            &client_text_request("alice", "req-other", "sess-other", "other"),
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();

    let epoch = store.claim_session_queue_owner("owner-1").await.unwrap();
    store
        .publish_session_queue_priority(&SessionQueuePriorityUpdate {
            session_id: "sess-owned".into(),
            generation: 0,
            owner_id: "owner-1".into(),
            owner_epoch: epoch,
            revision: 1,
            pending_user_count: 1,
            queue_held: false,
        })
        .await
        .unwrap();
    store.mark_queue_owner_unresolved("owner-1").await.unwrap();

    // Owner-1's recorded session remains fail-closed Pending.
    assert!(matches!(
        store
            .prepare_delivery_admission(
                &d_owned.delivery_id,
                "alice",
                true,
                false,
                Ok(prepared_ctx()),
            )
            .await
            .unwrap(),
        WorkerDeliveryPreparationOutcome::Pending(_)
    ));
    // Unrelated session has no row from owner-1 and is NOT globally wedged.
    assert!(matches!(
        store
            .prepare_delivery_admission(
                &d_other.delivery_id,
                "alice",
                true,
                false,
                Ok(prepared_ctx()),
            )
            .await
            .unwrap(),
        WorkerDeliveryPreparationOutcome::Ready(_)
    ));
}

#[tokio::test]
async fn scannable_fifo_head_filters_irrecoverable_old_uncertain_while_preserving_stale_reserved() {
    let (_dir, store) = open_store().await;
    let ctx = seed_primary(&store, "sess-clear", "agent-a", "t-gen0", true).await;

    // 1. Old-generation delivery left `submitting_uncertain` without any committed admission.
    let d_uncertain = store
        .reserve_delivery(
            &client_text_request("alice", "req-old-uncertain", "sess-clear", "uncertain"),
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();
    assert!(matches!(
        store
            .prepare_delivery_admission(
                &d_uncertain.delivery_id,
                "alice",
                true,
                false,
                Ok(prepared_ctx()),
            )
            .await
            .unwrap(),
        WorkerDeliveryPreparationOutcome::Ready(_)
    ));

    // 2. Old-generation delivery left `reserved` (must still be scanned so it settles Rejected).
    let d_stale_reserved = store
        .reserve_delivery(
            &client_text_request("alice", "req-old-reserved", "sess-clear", "stale"),
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();

    // Clear the session -> advances generation from 0 to 1.
    store.clear(&ctx, 0).await.unwrap();

    // 3. Fresh generation delivery at gen 1.
    let d_fresh = store
        .reserve_delivery(
            &client_text_request("alice", "req-fresh", "sess-clear", "fresh"),
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();

    // Both list and single-session scan filter out d_uncertain and select d_stale_reserved first!
    let listed = store.list_pending_delivery_heads(10, None).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].delivery_id, d_stale_reserved.delivery_id);
    let single = store
        .pending_delivery_head_for_session("sess-clear")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(single.delivery_id, d_stale_reserved.delivery_id);

    // Settling d_stale_reserved marks it Rejected (generation mismatch).
    assert!(matches!(
        store
            .prepare_delivery_admission(
                &d_stale_reserved.delivery_id,
                "alice",
                true,
                false,
                Ok(prepared_ctx()),
            )
            .await
            .unwrap(),
        WorkerDeliveryPreparationOutcome::Settled(r)
            if matches!(r.status, WorkerDeliveryReceiptStatus::Rejected { .. })
    ));

    // Now both list and single-session scan return d_fresh (gen 1), while d_uncertain stays Pending!
    let listed_after = store.list_pending_delivery_heads(10, None).await.unwrap();
    assert_eq!(listed_after.len(), 1);
    assert_eq!(listed_after[0].delivery_id, d_fresh.delivery_id);
    let single_after = store
        .pending_delivery_head_for_session("sess-clear")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(single_after.delivery_id, d_fresh.delivery_id);

    let old_receipt = store
        .delivery_receipt(&d_uncertain.delivery_id, "alice")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(old_receipt.status, WorkerDeliveryReceiptStatus::Pending);
}
