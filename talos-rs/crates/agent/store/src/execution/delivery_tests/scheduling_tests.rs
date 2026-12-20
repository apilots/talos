use super::*;
use agent_protocol::{AgentContext, AgentExecutionCommand, AgentRunIntent, AgentRunParams};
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

    let store = std::sync::Arc::new(store);
    let automation = crate::WorkerAutomationStore::new(store.clone());
    let AgentExecutionCommand::Run { params } =
        run_command_with_origin(&target, "setup", "setup", "setup", None)
    else {
        unreachable!()
    };
    automation
        .register_session("alice", &params.context, false, "local")
        .await
        .unwrap();
    let mut goal = crate::execution::automation::tests::goal("goal-1");
    goal.session_id.clone_from(&target.session_id);
    let mut task = crate::execution::automation::tests::task();
    task.id = "loop-1".into();
    task.session_id.clone_from(&target.session_id);
    automation.create_loop(&task).await.unwrap();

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
        if matches!(origin, AutomationTurnOrigin::Goal { .. }) {
            automation.clear_loop(&task).await.unwrap();
            automation.create_goal(&goal, None).await.unwrap();
        }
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

    // A pending delivery never blocks a User Turn.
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

    // The previously prepared D2 is now the FIFO head.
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

    // The same active Goal can run once the queue drains.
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

#[tokio::test]
async fn successful_delivery_preserves_the_latest_cancellation_until_a_user_turn() {
    let (_dir, store) = open_store().await;
    let target = seed_primary(&store, "target", "agent", "seed", true).await;
    admission_tests::cancel_turn(&store, &target, "cancelled").await;
    let cancelled = store
        .latest_dispatch_boundary("target")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cancelled.1.identity.turn_id, "cancelled");
    let delivery = store
        .reserve_delivery(
            &client_text_req("alice", "key", "target", "body"),
            Default::default(),
        )
        .await
        .unwrap();
    let prepared = forward_tests::admit_forward(&store, &delivery.delivery_id).await;
    finish_turn(&store, &target, &prepared.turn_id, 3, vec![]).await;
    assert_eq!(
        store.latest_dispatch_boundary("target").await.unwrap(),
        Some(cancelled)
    );
    seed_run(&store, &target, "user", SessionTreeIdentity::Primary, true).await;
    assert_eq!(
        store
            .latest_dispatch_boundary("target")
            .await
            .unwrap()
            .unwrap()
            .1
            .identity
            .turn_id,
        "user"
    );
}
