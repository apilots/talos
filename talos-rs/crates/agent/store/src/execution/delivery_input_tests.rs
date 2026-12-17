use super::*;
use agent_protocol::{
    AgentContext, AgentExecutionCommand, AgentInputParams, AgentRunIntent, AgentRunParams,
};
use talos_agent_api::{
    AgentEvent, AgentMessageBlock, AgentMessageBlockContent, AgentMessageBlockStatus, AgentTurnRef,
    AgentTurnStarted, AgentUserContent,
};
use talos_types::{ModelRef, ModelSelection, SessionTreeIdentity};

fn delivery_run_command(
    session: &AgentSessionContext,
    turn_id: &str,
    message_id: &str,
    delivery_input: Option<&str>,
    text: &str,
) -> AgentExecutionCommand {
    AgentExecutionCommand::Run {
        params: Box::new(AgentRunParams {
            subagent_limit: None,
            command: None,
            automation_origin: None,
            delivery_input: delivery_input.map(str::to_owned),
            context: AgentContext {
                tree_identity: SessionTreeIdentity::Primary,
                history_cursor: None,
                session: session.clone(),
                turn_id: turn_id.into(),
                project_id: None,
                working_directory: None,
                environment: None,
                model: None,
                model_selection: ModelSelection::without_reasoning(ModelRef {
                    provider: "test".into(),
                    id: "model".into(),
                }),
                permission_mode: None,
            },
            input: AgentMessage {
                message_id: message_id.into(),
                turn_id: turn_id.into(),
                role: AgentMessageRole::User,
                status: AgentMessageStatus::Completed,
                blocks: vec![AgentMessageBlock {
                    block_id: format!("block-{message_id}"),
                    status: AgentMessageBlockStatus::Completed,
                    content: AgentMessageBlockContent::UserContent(AgentUserContent::Text {
                        text: text.into(),
                    }),
                    started_at: 1,
                    completed_at: Some(1),
                }],
                created_at: 1,
                completed_at: Some(1),
            },
            intent: AgentRunIntent::Start,
        }),
    }
}

fn admission_events(identity: &AgentTurnRef, command: &AgentExecutionCommand) -> Vec<AgentEvent> {
    let AgentExecutionCommand::Run { params } = command else {
        unreachable!()
    };
    vec![
        AgentEvent {
            identity: identity.clone(),
            sequence: 1,
            occurred_at: 1,
            payload: AgentEventPayload::TurnStarted(AgentTurnStarted {}),
        },
        AgentEvent {
            identity: identity.clone(),
            sequence: 2,
            occurred_at: 1,
            payload: AgentEventPayload::MessageCompleted(params.input.clone()),
        },
    ]
}

#[tokio::test]
async fn old_admission_without_delivery_input_defaults_absent_and_roundtrips_none() {
    let dir = tempfile::tempdir().unwrap();
    let store = WorkerExecutionStore::open(&dir.path().join("worker.sqlite"))
        .await
        .unwrap();
    let sess = session();
    // Simulate a legacy turn_admissions JSON payload without `delivery_input`.
    let legacy_turn = AgentTurnRef::new(&sess.session_id, "legacy-turn");
    let legacy_cmd = delivery_run_command(&sess, "legacy-turn", "legacy-msg", None, "legacy");
    let legacy_events = admission_events(&legacy_turn, &legacy_cmd);
    let mut legacy_ckpt = checkpoint(2);
    if let AgentExecutionCommand::Run { params } = &legacy_cmd {
        legacy_ckpt.messages.push(params.input.clone());
    }
    store
        .admit(&sess, &legacy_cmd, legacy_events, &legacy_ckpt)
        .await
        .unwrap();

    // Strip `delivery_input` (if any) from stored request_json to mimic pre-2.2 DB rows.
    sqlx::query(
        "UPDATE turn_admissions
         SET request_json = json_remove(request_json, '$.params.delivery_input')
         WHERE session_id = ? AND turn_id = ?",
    )
    .bind(&sess.session_id)
    .bind("legacy-turn")
    .execute(&store.pool)
    .await
    .unwrap();

    assert_eq!(store.turn_delivery_input(&legacy_turn).await.unwrap(), None);
    assert_eq!(
        store.turn_automation_origin(&legacy_turn).await.unwrap(),
        None
    );

    let page = read_page(&store, &sess, None, 20).await;
    assert!(page.events.iter().all(|fact| fact.delivery_input.is_none()));
}

#[tokio::test]
async fn delivery_admission_preserves_delivery_id_separately_from_original_message_id() {
    let dir = tempfile::tempdir().unwrap();
    let store = WorkerExecutionStore::open(&dir.path().join("worker.sqlite"))
        .await
        .unwrap();
    let target = session();
    let mut caller = session();
    caller.session_id = "caller-session".into();

    // Seed target primary session first so reserve_delivery can target it.
    let seed_cmd = delivery_run_command(&target, "seed-turn", "seed-msg", None, "seed");
    let seed_id = AgentTurnRef::new(&target.session_id, "seed-turn");
    store
        .admit(
            &target,
            &seed_cmd,
            admission_events(&seed_id, &seed_cmd),
            &checkpoint(2),
        )
        .await
        .unwrap();
    finish_turn(&store, &target, "seed-turn", 3).await;

    // Reserve a delivery with an original message_id distinct from delivery_id.
    let receipt = store
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: target.workspace.user_id.clone(),
                    client_request_id: "client-req-1".into(),
                },
                target_session_id: target.session_id.clone(),
                input: WorkerDeliveryInput::Text {
                    text: "hello target".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();
    assert_ne!(receipt.delivery_id, receipt.message_id);

    // Destination Turn uses delivery_id as input.message_id while session_deliveries retains receipt.message_id.
    let dest_turn = AgentTurnRef::new(&target.session_id, "dest-turn");
    let dest_cmd = delivery_run_command(
        &target,
        "dest-turn",
        &receipt.delivery_id,
        Some(&receipt.delivery_id),
        "hello target",
    );
    let dest_events = admission_events(&dest_turn, &dest_cmd);
    store
        .admit(&target, &dest_cmd, dest_events, &checkpoint(2))
        .await
        .unwrap();
    finish_turn(&store, &target, "dest-turn", 3).await;

    let saved_receipt = store
        .delivery_receipt(&receipt.delivery_id, &target.workspace.user_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved_receipt.message_id, receipt.message_id);
    assert_ne!(saved_receipt.message_id, receipt.delivery_id);

    assert_eq!(
        store.turn_delivery_input(&dest_turn).await.unwrap(),
        Some(receipt.delivery_id.clone())
    );
    assert_eq!(
        store.turn_automation_origin(&dest_turn).await.unwrap(),
        None
    );

    let page = read_page(&store, &target, None, 20).await;
    let dest_facts: Vec<_> = page
        .events
        .iter()
        .filter(|fact| fact.event.identity == dest_turn)
        .collect();
    assert_eq!(dest_facts.len(), 3);
    assert_eq!(dest_facts[0].delivery_input, None);
    assert_eq!(
        dest_facts[1].delivery_input.as_deref(),
        Some(receipt.delivery_id.as_str())
    );
    assert_eq!(dest_facts[2].delivery_input, None);
}

#[tokio::test]
async fn store_rejects_steering_claiming_and_invalid_delivery_admissions() {
    let dir = tempfile::tempdir().unwrap();
    let store = WorkerExecutionStore::open(&dir.path().join("worker.sqlite"))
        .await
        .unwrap();
    let target = session();

    let seed_cmd = delivery_run_command(&target, "seed-turn", "seed-msg", None, "seed");
    let seed_id = AgentTurnRef::new(&target.session_id, "seed-turn");
    store
        .admit(
            &target,
            &seed_cmd,
            admission_events(&seed_id, &seed_cmd),
            &checkpoint(2),
        )
        .await
        .unwrap();

    let receipt = store
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: target.workspace.user_id.clone(),
                    client_request_id: "client-req-2".into(),
                },
                target_session_id: target.session_id.clone(),
                input: WorkerDeliveryInput::Text {
                    text: "delivery payload".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();

    // Steering an active Turn using delivery_id as input.message_id is rejected.
    let steer_cmd = AgentExecutionCommand::Input {
        params: Box::new(AgentInputParams {
            command: None,
            agent_id: target.agent_id.clone(),
            identity: seed_id.clone(),
            input: AgentMessage {
                message_id: receipt.delivery_id.clone(),
                turn_id: seed_id.turn_id.clone(),
                role: AgentMessageRole::User,
                status: AgentMessageStatus::Completed,
                blocks: vec![],
                created_at: 1,
                completed_at: Some(1),
            },
        }),
    };
    let steer_err = store
        .admit(
            &target,
            &steer_cmd,
            vec![AgentEvent {
                identity: seed_id.clone(),
                sequence: 3,
                occurred_at: 1,
                payload: AgentEventPayload::MessageCompleted(AgentMessage {
                    message_id: receipt.delivery_id.clone(),
                    turn_id: seed_id.turn_id.clone(),
                    role: AgentMessageRole::User,
                    status: AgentMessageStatus::Completed,
                    blocks: vec![],
                    created_at: 1,
                    completed_at: Some(1),
                }),
            }],
            &checkpoint(3),
        )
        .await
        .unwrap_err();
    assert_eq!(steer_err.error_code(), ErrorCode::InvalidRequest);

    finish_turn(&store, &target, "seed-turn", 3).await;

    // Non-delivery Run cannot claim delivery_id without delivery_input.
    let steal_turn = AgentTurnRef::new(&target.session_id, "steal-turn");
    let steal_cmd = delivery_run_command(
        &target,
        "steal-turn",
        &receipt.delivery_id,
        None,
        "delivery payload",
    );
    let steal_err = store
        .admit(
            &target,
            &steal_cmd,
            admission_events(&steal_turn, &steal_cmd),
            &checkpoint(2),
        )
        .await
        .unwrap_err();
    assert_eq!(steal_err.error_code(), ErrorCode::InvalidRequest);

    // Wrong message_id with delivery_input is rejected.
    let wrong_id_turn = AgentTurnRef::new(&target.session_id, "wrong-id-turn");
    let wrong_id_cmd = delivery_run_command(
        &target,
        "wrong-id-turn",
        "other-msg",
        Some(&receipt.delivery_id),
        "delivery payload",
    );
    let wrong_err = store
        .admit(
            &target,
            &wrong_id_cmd,
            admission_events(&wrong_id_turn, &wrong_id_cmd),
            &checkpoint(2),
        )
        .await
        .unwrap_err();
    assert_eq!(wrong_err.error_code(), ErrorCode::InvalidRequest);

    // Dual automation + delivery origin is rejected.
    let mut dual_cmd = delivery_run_command(
        &target,
        "dual-turn",
        &receipt.delivery_id,
        Some(&receipt.delivery_id),
        "delivery payload",
    );
    if let AgentExecutionCommand::Run { params } = &mut dual_cmd {
        params.automation_origin = Some(talos_types::AutomationTurnOrigin::Goal {
            goal_id: "goal-1".into(),
            objective_revision: 1,
        });
    }
    let dual_turn = AgentTurnRef::new(&target.session_id, "dual-turn");
    let dual_err = store
        .admit(
            &target,
            &dual_cmd,
            admission_events(&dual_turn, &dual_cmd),
            &checkpoint(2),
        )
        .await
        .unwrap_err();
    assert_eq!(dual_err.error_code(), ErrorCode::InvalidRequest);
}

#[tokio::test]
async fn store_enforces_reservation_scope_text_sequence_and_prevents_reuse_while_preserving_replay()
{
    let dir = tempfile::tempdir().unwrap();
    let store = WorkerExecutionStore::open(&dir.path().join("worker.sqlite"))
        .await
        .unwrap();
    let target = session();
    let mut other_session = session();
    other_session.session_id = "other-session".into();
    let mut other_user = session();
    other_user.session_id = "bob-session".into();
    other_user.workspace.user_id = "bob".into();

    for (ctx, turn) in [
        (&target, "seed-t"),
        (&other_session, "seed-other"),
        (&other_user, "seed-bob"),
    ] {
        let cmd = delivery_run_command(ctx, turn, "seed-msg", None, "seed");
        let id = AgentTurnRef::new(&ctx.session_id, turn);
        store
            .admit(ctx, &cmd, admission_events(&id, &cmd), &checkpoint(2))
            .await
            .unwrap();
        finish_turn(&store, ctx, turn, 3).await;
    }

    let receipt = store
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: target.workspace.user_id.clone(),
                    client_request_id: "req-enforce-1".into(),
                },
                target_session_id: target.session_id.clone(),
                input: WorkerDeliveryInput::Text {
                    text: "authorized body".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();

    // 1. Forged delivery_id not in session_deliveries is rejected.
    let forged_turn = AgentTurnRef::new(&target.session_id, "forged-turn");
    let forged_cmd = delivery_run_command(
        &target,
        "forged-turn",
        "forged-delivery-id",
        Some("forged-delivery-id"),
        "authorized body",
    );
    let err = store
        .admit(
            &target,
            &forged_cmd,
            admission_events(&forged_turn, &forged_cmd),
            &checkpoint(2),
        )
        .await
        .unwrap_err();
    assert_eq!(err.error_code(), ErrorCode::InvalidRequest);

    // 2. Mismatched target session is rejected.
    let wrong_target_turn = AgentTurnRef::new(&other_session.session_id, "wrong-tgt-turn");
    let wrong_target_cmd = delivery_run_command(
        &other_session,
        "wrong-tgt-turn",
        &receipt.delivery_id,
        Some(&receipt.delivery_id),
        "authorized body",
    );
    let err = store
        .admit(
            &other_session,
            &wrong_target_cmd,
            admission_events(&wrong_target_turn, &wrong_target_cmd),
            &checkpoint(2),
        )
        .await
        .unwrap_err();
    assert_eq!(err.error_code(), ErrorCode::PermissionDenied);

    // 3. Mismatched account (user_id) is rejected.
    let wrong_user_turn = AgentTurnRef::new(&other_user.session_id, "wrong-user-turn");
    let wrong_user_cmd = delivery_run_command(
        &other_user,
        "wrong-user-turn",
        &receipt.delivery_id,
        Some(&receipt.delivery_id),
        "authorized body",
    );
    let err = store
        .admit(
            &other_user,
            &wrong_user_cmd,
            admission_events(&wrong_user_turn, &wrong_user_cmd),
            &checkpoint(2),
        )
        .await
        .unwrap_err();
    assert_eq!(err.error_code(), ErrorCode::PermissionDenied);

    // 4. Mismatched text is rejected.
    let tampered_turn = AgentTurnRef::new(&target.session_id, "tampered-turn");
    let tampered_cmd = delivery_run_command(
        &target,
        "tampered-turn",
        &receipt.delivery_id,
        Some(&receipt.delivery_id),
        "tampered body",
    );
    let err = store
        .admit(
            &target,
            &tampered_cmd,
            admission_events(&tampered_turn, &tampered_cmd),
            &checkpoint(2),
        )
        .await
        .unwrap_err();
    assert_eq!(err.error_code(), ErrorCode::InvalidRequest);

    // 5. Extra/late steer event in admission batch is rejected.
    let late_turn = AgentTurnRef::new(&target.session_id, "late-events-turn");
    let late_cmd = delivery_run_command(
        &target,
        "late-events-turn",
        &receipt.delivery_id,
        Some(&receipt.delivery_id),
        "authorized body",
    );
    let mut late_events = admission_events(&late_turn, &late_cmd);
    late_events.insert(
        1,
        AgentEvent {
            identity: late_turn.clone(),
            sequence: 2,
            occurred_at: 1,
            payload: AgentEventPayload::MessageCompleted(AgentMessage {
                message_id: "prior-msg".into(),
                turn_id: "late-events-turn".into(),
                role: AgentMessageRole::User,
                status: AgentMessageStatus::Completed,
                blocks: vec![],
                created_at: 1,
                completed_at: Some(1),
            }),
        },
    );
    late_events[2].sequence = 3;
    let err = store
        .admit(&target, &late_cmd, late_events, &checkpoint(3))
        .await
        .unwrap_err();
    assert_eq!(err.error_code(), ErrorCode::InvalidRequest);

    // 6. Valid admission with command identity succeeds (and does not settle receipt).
    let valid_turn = AgentTurnRef::new(&target.session_id, "valid-turn-1");
    let mut valid_cmd = delivery_run_command(
        &target,
        "valid-turn-1",
        &receipt.delivery_id,
        Some(&receipt.delivery_id),
        "authorized body",
    );
    if let AgentExecutionCommand::Run { params } = &mut valid_cmd {
        params.command = Some(agent_protocol::AgentCommandIdentity {
            command: talos_types::IdempotentCommand::TurnSubmission,
            idempotency_key: "key-1".into(),
            request_id: "req-1".into(),
        });
    }
    store
        .admit(
            &target,
            &valid_cmd,
            admission_events(&valid_turn, &valid_cmd),
            &checkpoint(2),
        )
        .await
        .unwrap();

    // Receipt remains pending (no settlement in PR 2.2).
    assert_eq!(
        store
            .delivery_receipt(&receipt.delivery_id, &target.workspace.user_id)
            .await
            .unwrap()
            .unwrap()
            .status,
        WorkerDeliveryReceiptStatus::Pending
    );

    // Replay of the exact admitted command succeeds.
    assert!(store
        .admission(&target, &valid_turn, &valid_cmd)
        .await
        .unwrap()
        .is_some());

    finish_turn(&store, &target, "valid-turn-1", 3).await;

    // 7. Second Turn trying to reuse the same delivery_id (with a different command key or None) is rejected.
    let reuse_turn = AgentTurnRef::new(&target.session_id, "reuse-turn-2");
    let mut reuse_cmd = delivery_run_command(
        &target,
        "reuse-turn-2",
        &receipt.delivery_id,
        Some(&receipt.delivery_id),
        "authorized body",
    );
    if let AgentExecutionCommand::Run { params } = &mut reuse_cmd {
        params.command = Some(agent_protocol::AgentCommandIdentity {
            command: talos_types::IdempotentCommand::TurnSubmission,
            idempotency_key: "key-2".into(),
            request_id: "req-2".into(),
        });
    }
    let err = store
        .admit(
            &target,
            &reuse_cmd,
            admission_events(&reuse_turn, &reuse_cmd),
            &checkpoint(2),
        )
        .await
        .unwrap_err();
    assert_eq!(err.error_code(), ErrorCode::Conflict);

    // Even after turn_1 finishes, replay of admitted command still works.
    assert!(store
        .admission(&target, &valid_turn, &valid_cmd)
        .await
        .unwrap()
        .is_some());

    // 8. Non-pending reservations (admitted / rejected) cannot be admitted.
    let r_admitted = store
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: target.workspace.user_id.clone(),
                    client_request_id: "req-admitted".into(),
                },
                target_session_id: target.session_id.clone(),
                input: WorkerDeliveryInput::Text {
                    text: "already admitted".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();
    sqlx::query(
        "UPDATE session_deliveries SET status = 'admitted', admitted_turn_id = 'valid-turn-1' WHERE delivery_id = ?",
    )
    .bind(&r_admitted.delivery_id)
    .execute(&store.pool)
    .await
    .unwrap();
    let non_pending_turn = AgentTurnRef::new(&target.session_id, "non-pending-turn");
    let non_pending_cmd = delivery_run_command(
        &target,
        "non-pending-turn",
        &r_admitted.delivery_id,
        Some(&r_admitted.delivery_id),
        "already admitted",
    );
    let err = store
        .admit(
            &target,
            &non_pending_cmd,
            admission_events(&non_pending_turn, &non_pending_cmd),
            &checkpoint(2),
        )
        .await
        .unwrap_err();
    assert_eq!(err.error_code(), ErrorCode::Conflict);

    // 9. Stale generation after clear() cannot admit an old-generation reservation.
    let r_gen0 = store
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: target.workspace.user_id.clone(),
                    client_request_id: "req-gen0".into(),
                },
                target_session_id: target.session_id.clone(),
                input: WorkerDeliveryInput::Text {
                    text: "gen0 body".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();
    store.clear(&target, 0).await.unwrap();
    let gen1_turn = AgentTurnRef::new(&target.session_id, "gen1-turn");
    let gen1_cmd = delivery_run_command(
        &target,
        "gen1-turn",
        &r_gen0.delivery_id,
        Some(&r_gen0.delivery_id),
        "gen0 body",
    );
    let err = store
        .admit(
            &target,
            &gen1_cmd,
            admission_events(&gen1_turn, &gen1_cmd),
            &checkpoint(2),
        )
        .await
        .unwrap_err();
    assert_eq!(err.error_code(), ErrorCode::Conflict);
}
