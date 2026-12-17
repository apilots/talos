use super::*;
use agent_protocol::{
    AgentContext, AgentExecutionCommand, AgentExecutionSettlement, AgentRunCheckpoint,
    AgentRunIntent, AgentRunParams,
};
use talos_agent_api::{
    AgentAssistantText, AgentAssistantTextPhase, AgentEvent, AgentEventPayload, AgentMessage,
    AgentMessageBlock, AgentMessageBlockContent, AgentMessageBlockStatus, AgentMessageRole,
    AgentMessageStatus, AgentRunMetrics, AgentTurnFailed, AgentTurnRef, AgentTurnStarted,
    AgentUserContent,
};
use talos_types::{ModelRef, ModelSelection, SessionTreeIdentity, UserPermissionMode};

fn ctx_with_policy(
    permission_mode: Option<UserPermissionMode>,
    environment: Option<talos_types::talos::TalosSessionEnvironment>,
) -> WorkerDeliveryPreparedContext {
    WorkerDeliveryPreparedContext {
        history_cursor: None,
        project_id: Some("proj-1".into()),
        working_directory: None,
        environment,
        model: None,
        model_selection: ModelSelection::without_reasoning(ModelRef {
            provider: "test".into(),
            id: "test".into(),
        }),
        permission_mode,
    }
}

fn run_events_for(cmd: &AgentExecutionCommand) -> Vec<AgentEvent> {
    let AgentExecutionCommand::Run { params } = cmd else {
        unreachable!()
    };
    let identity = AgentTurnRef::new(&params.context.session.session_id, &params.context.turn_id);
    vec![
        AgentEvent {
            identity: identity.clone(),
            sequence: 1,
            occurred_at: params.input.created_at,
            payload: AgentEventPayload::TurnStarted(AgentTurnStarted {}),
        },
        AgentEvent {
            identity,
            sequence: 2,
            occurred_at: params.input.created_at,
            payload: AgentEventPayload::MessageCompleted(params.input.clone()),
        },
    ]
}

#[tokio::test]
async fn direct_unprepared_calls_and_tampered_context_or_timestamps_are_rejected() {
    let (_dir, store) = open_store().await;
    let target = seed_primary(&store, "target", "agent-b", "t-seed", true).await;
    let limits = WorkerDeliveryLimits::default();

    let receipt = store
        .reserve_delivery(
            &client_text_req("alice", "req-unprep", "target", "must prepare first"),
            limits,
        )
        .await
        .unwrap();

    // Direct unprepared call (reserved, prepared_* all NULL) fails both validate_delivery_admission and admit.
    let direct_turn = AgentTurnRef::new("target", "direct-turn");
    let direct_params = AgentRunParams {
        subagent_limit: None,
        command: None,
        automation_origin: None,
        delivery_input: Some(receipt.delivery_id.clone()),
        context: AgentContext {
            tree_identity: SessionTreeIdentity::Primary,
            history_cursor: None,
            session: target.clone(),
            turn_id: direct_turn.turn_id.clone(),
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
        input: AgentMessage {
            message_id: receipt.delivery_id.clone(),
            turn_id: direct_turn.turn_id.clone(),
            role: AgentMessageRole::User,
            status: AgentMessageStatus::Completed,
            blocks: vec![AgentMessageBlock {
                block_id: format!("{}_block_0", receipt.delivery_id),
                status: AgentMessageBlockStatus::Completed,
                content: AgentMessageBlockContent::UserContent(AgentUserContent::Text {
                    text: "must prepare first".into(),
                }),
                started_at: 1,
                completed_at: Some(1),
            }],
            created_at: 1,
            completed_at: Some(1),
        },
        intent: AgentRunIntent::Start,
    };
    assert!(store
        .validate_delivery_admission(&target, &direct_params)
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    let direct_cmd = AgentExecutionCommand::Run {
        params: Box::new(direct_params.clone()),
    };
    assert!(store
        .admit(
            &target,
            &direct_cmd,
            run_events_for(&direct_cmd),
            &checkpoint(2),
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));

    // Legitimate preparation succeeds, then tampered permission_mode / timestamps / block_id fail live admission.
    let WorkerDeliveryPreparationOutcome::Ready(prepared) = store
        .prepare_delivery_admission(
            &receipt.delivery_id,
            "alice",
            true,
            false,
            Ok(ctx_with_policy(
                Some(UserPermissionMode::ApproveForMe),
                None,
            )),
        )
        .await
        .unwrap()
    else {
        panic!("expected Ready");
    };

    let mut bad_perm = prepared.canonical_run_params();
    bad_perm.context.permission_mode = Some(UserPermissionMode::FullAccess);
    assert!(store
        .validate_delivery_admission(&target, &bad_perm)
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    let bad_perm_cmd = AgentExecutionCommand::Run {
        params: Box::new(bad_perm),
    };
    assert!(store
        .admit(
            &target,
            &bad_perm_cmd,
            run_events_for(&bad_perm_cmd),
            &checkpoint(2),
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));

    let mut bad_ts = prepared.canonical_run_params();
    bad_ts.input.created_at += 10;
    let bad_ts_cmd = AgentExecutionCommand::Run {
        params: Box::new(bad_ts),
    };
    assert!(store
        .admit(
            &target,
            &bad_ts_cmd,
            run_events_for(&bad_ts_cmd),
            &checkpoint(2),
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));

    let mut bad_block_id = prepared.canonical_run_params();
    bad_block_id.input.blocks[0].block_id = "forged-block".into();
    let bad_block_cmd = AgentExecutionCommand::Run {
        params: Box::new(bad_block_id),
    };
    assert!(store
        .admit(
            &target,
            &bad_block_cmd,
            run_events_for(&bad_block_cmd),
            &checkpoint(2),
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));

    // Exact canonical submission succeeds.
    let exact_cmd = AgentExecutionCommand::Run {
        params: Box::new(prepared.canonical_run_params()),
    };
    store
        .admit(
            &target,
            &exact_cmd,
            run_events_for(&exact_cmd),
            &checkpoint(2),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn stale_caller_source_and_cancellation_after_prepare_fail_at_final_admission() {
    let (_dir, store) = open_store().await;
    let caller_ctx = seed_primary(&store, "caller", "agent-a", "t-call", false).await;
    let target_ctx = seed_primary(&store, "target", "agent-b", "t-seed", true).await;
    let source_ctx = session_ctx("source", "alice", "ws-1", "agent-c");
    seed_run(
        &store,
        &source_ctx,
        "t-src",
        SessionTreeIdentity::Primary,
        false,
    )
    .await;
    finish_turn(
        &store,
        &source_ctx,
        "t-src",
        2,
        vec![make_message(
            "t-src",
            "src-msg",
            AgentMessageRole::Agent,
            vec![AgentMessageBlockContent::AssistantText(
                AgentAssistantText {
                    phase: AgentAssistantTextPhase::FinalAnswer,
                    text: "forward me".into(),
                },
            )],
        )],
    )
    .await;

    let limits = WorkerDeliveryLimits::default();
    let d_caller = store
        .reserve_delivery(
            &tool_text_req(
                "alice",
                caller("caller", "t-call", "agent-a"),
                "call-stale",
                WorkerDeliveryCausalOrigin::FreshTurn,
                "target",
                "caller stale after prepare",
            ),
            limits,
        )
        .await
        .unwrap();
    let d_source = store
        .reserve_delivery(
            &forward_req(
                WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "fwd-stale".into(),
                },
                "target",
                "source",
                "t-src",
                "src-msg",
            ),
            limits,
        )
        .await
        .unwrap();
    let d_cancel = store
        .reserve_delivery(
            &client_text_req("alice", "c-late", "target", "cancel after prepare"),
            limits,
        )
        .await
        .unwrap();

    // Prepare all three deliveries legitimately.
    let WorkerDeliveryPreparationOutcome::Ready(prep_caller) = store
        .prepare_delivery_admission(
            &d_caller.delivery_id,
            "alice",
            true,
            false,
            Ok(ctx_with_policy(None, None)),
        )
        .await
        .unwrap()
    else {
        panic!("expected Ready");
    };
    let WorkerDeliveryPreparationOutcome::Ready(prep_source) = store
        .prepare_delivery_admission(
            &d_source.delivery_id,
            "alice",
            true,
            false,
            Ok(ctx_with_policy(None, None)),
        )
        .await
        .unwrap()
    else {
        panic!("expected Ready");
    };
    let WorkerDeliveryPreparationOutcome::Ready(prep_cancel) = store
        .prepare_delivery_admission(
            &d_cancel.delivery_id,
            "alice",
            true,
            false,
            Ok(ctx_with_policy(None, None)),
        )
        .await
        .unwrap()
    else {
        panic!("expected Ready");
    };

    // Mutate state AFTER prepare: clear caller, clear forward source, cancel target.
    finish_turn(&store, &caller_ctx, "t-call", 2, vec![]).await;
    store.clear(&caller_ctx, 0).await.unwrap();
    store.clear(&source_ctx, 0).await.unwrap();

    seed_run(
        &store,
        &target_ctx,
        "t-cancel",
        SessionTreeIdentity::Primary,
        false,
    )
    .await;
    store
        .append(
            &target_ctx,
            vec![AgentEvent {
                identity: AgentTurnRef::new("target", "t-cancel"),
                sequence: 2,
                occurred_at: 2,
                payload: AgentEventPayload::TurnFailed(AgentTurnFailed {
                    error: TalosError::new(ErrorCode::Cancelled, "Cancelled").to_api_error(),
                    retryable: false,
                }),
            }],
            &AgentRunCheckpoint {
                last_sequence: 2,
                messages: vec![],
                metrics: AgentRunMetrics::default(),
            },
            Some(AgentExecutionSettlement::Finished {
                memory_usage: vec![],
                metrics: AgentRunMetrics::default(),
            }),
        )
        .await
        .unwrap();

    // Direct final admission must reject all three under SQLite writer protection.
    for prep in [&prep_caller, &prep_source, &prep_cancel] {
        let cmd = AgentExecutionCommand::Run {
            params: Box::new(prep.canonical_run_params()),
        };
        assert!(store
            .admit(&target_ctx, &cmd, run_events_for(&cmd), &checkpoint(2))
            .await
            .unwrap_err()
            .is_code(ErrorCode::Conflict));
    }

    // Retry preparation cleanly transitions all three to Rejected.
    for id in [
        &d_caller.delivery_id,
        &d_source.delivery_id,
        &d_cancel.delivery_id,
    ] {
        let outcome = store
            .prepare_delivery_admission(id, "alice", true, false, Ok(ctx_with_policy(None, None)))
            .await
            .unwrap();
        assert!(matches!(
            outcome,
            WorkerDeliveryPreparationOutcome::Settled(WorkerDeliveryReceipt {
                status: WorkerDeliveryReceiptStatus::Rejected { .. },
                ..
            })
        ));
    }
}

#[tokio::test]
async fn changed_permission_or_environment_on_retry_rejects_safely_without_silent_reuse() {
    let (_dir, store) = open_store().await;
    seed_primary(&store, "target", "agent-b", "t-seed", true).await;
    let receipt = store
        .reserve_delivery(
            &client_text_req("alice", "req-perm-change", "target", "perm check"),
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();

    let WorkerDeliveryPreparationOutcome::Ready(_) = store
        .prepare_delivery_admission(
            &receipt.delivery_id,
            "alice",
            true,
            false,
            Ok(ctx_with_policy(Some(UserPermissionMode::FullAccess), None)),
        )
        .await
        .unwrap()
    else {
        panic!("expected Ready");
    };
    store
        .settle_delivery_submission_outcome(
            &receipt.delivery_id,
            "alice",
            WorkerDeliverySubmissionOutcome::RestorePrepared,
        )
        .await
        .unwrap();

    // Retrying with a changed permission mode must reject instead of silently reusing FullAccess.
    let outcome = store
        .prepare_delivery_admission(
            &receipt.delivery_id,
            "alice",
            true,
            false,
            Ok(ctx_with_policy(
                Some(UserPermissionMode::ApproveForMe),
                None,
            )),
        )
        .await
        .unwrap();
    assert!(matches!(
        outcome,
        WorkerDeliveryPreparationOutcome::Settled(WorkerDeliveryReceipt {
            status: WorkerDeliveryReceiptStatus::Rejected { .. },
            ..
        })
    ));
}

#[tokio::test]
async fn wrong_journal_evidence_fails_reconciliation_and_historical_admitted_reads_survive() {
    let (_dir, store) = open_store().await;
    let target = seed_primary(&store, "target", "agent-b", "t-seed", true).await;
    let limits = WorkerDeliveryLimits::default();

    // 1. Tampered turn_admissions.input_id or request_json or TurnLog payload fails reconciliation.
    let r1 = store
        .reserve_delivery(
            &client_text_req("alice", "req-tamper-journal", "target", "journal check"),
            limits,
        )
        .await
        .unwrap();
    let WorkerDeliveryPreparationOutcome::Ready(prep) = store
        .prepare_delivery_admission(
            &r1.delivery_id,
            "alice",
            true,
            false,
            Ok(ctx_with_policy(None, None)),
        )
        .await
        .unwrap()
    else {
        panic!("expected Ready");
    };
    let cmd = AgentExecutionCommand::Run {
        params: Box::new(prep.canonical_run_params()),
    };
    store
        .admit(&target, &cmd, run_events_for(&cmd), &checkpoint(2))
        .await
        .unwrap();
    // Revert session_deliveries to pending/submitting_uncertain to simulate lost ACK,
    // then tamper turn_admissions.input_id so it mismatches command_key.
    sqlx::query(
        "UPDATE session_deliveries
         SET status = 'pending', admitted_turn_id = NULL, submission_state = 'submitting_uncertain'
         WHERE delivery_id = ?",
    )
    .bind(&r1.delivery_id)
    .execute(&store.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE turn_admissions SET input_id = 'tampered-input-id' WHERE turn_id = ?")
        .bind(&prep.turn_id)
        .execute(&store.pool)
        .await
        .unwrap();

    assert!(store
        .reconcile_delivery_committed(&r1.delivery_id, "alice")
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));

    // Restore valid input_id, then tamper turn_admissions.turn_id while keeping input_id and request_json matching prepared!
    let valid_input_id = crate::execution::command_key(&cmd).unwrap();
    let good_request_json = crate::execution::encode(&cmd).unwrap();
    sqlx::query(
        "UPDATE turn_admissions SET input_id = ?, turn_id = 'mismatched-turn' WHERE turn_id = ?",
    )
    .bind(&valid_input_id)
    .bind(&prep.turn_id)
    .execute(&store.pool)
    .await
    .unwrap();
    assert!(store
        .reconcile_delivery_committed(&r1.delivery_id, "alice")
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));

    // Restore turn_id, then tamper request_json permission_mode -> must still fail Conflict!
    let mut bad_cmd = prep.canonical_run_params();
    bad_cmd.context.permission_mode = Some(UserPermissionMode::ApproveForMe);
    let bad_request_json = crate::execution::encode(&AgentExecutionCommand::Run {
        params: Box::new(bad_cmd),
    })
    .unwrap();
    sqlx::query("UPDATE turn_admissions SET turn_id = ?, request_json = ? WHERE input_id = ?")
        .bind(&prep.turn_id)
        .bind(&bad_request_json)
        .bind(&valid_input_id)
        .execute(&store.pool)
        .await
        .unwrap();
    assert!(store
        .reconcile_delivery_committed(&r1.delivery_id, "alice")
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));

    // Restore exact request_json -> reconciliation succeeds!
    sqlx::query("UPDATE turn_admissions SET request_json = ? WHERE turn_id = ?")
        .bind(&good_request_json)
        .bind(&prep.turn_id)
        .execute(&store.pool)
        .await
        .unwrap();
    let recovered = store
        .reconcile_delivery_committed(&r1.delivery_id, "alice")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        recovered.status,
        WorkerDeliveryReceiptStatus::Admitted {
            turn: AgentTurnRef::new("target", &prep.turn_id),
        }
    );

    // 2. Historical admitted row (prepared_* NULL, status='admitted') continues reading cleanly.
    let r_hist = store
        .reserve_delivery(
            &client_text_req("alice", "req-hist", "target", "historical"),
            limits,
        )
        .await
        .unwrap();
    sqlx::query(
        "UPDATE session_deliveries
         SET status = 'admitted', admitted_turn_id = 'hist-turn', submission_state = 'admitted'
         WHERE delivery_id = ?",
    )
    .bind(&r_hist.delivery_id)
    .execute(&store.pool)
    .await
    .unwrap();
    assert_eq!(
        store
            .delivery_receipt(&r_hist.delivery_id, "alice")
            .await
            .unwrap()
            .unwrap()
            .status,
        WorkerDeliveryReceiptStatus::Admitted {
            turn: AgentTurnRef::new("target", "hist-turn"),
        }
    );
    assert!(matches!(
        store
            .reconcile_delivery_committed(&r_hist.delivery_id, "alice")
            .await
            .unwrap(),
        Some(WorkerDeliveryReceipt {
            status: WorkerDeliveryReceiptStatus::Admitted { .. },
            ..
        })
    ));
}

#[tokio::test]
async fn transient_validation_failures_propagate_pending_while_explicit_denials_reject() {
    let (_dir, store) = open_store().await;
    let caller_ctx = seed_primary(&store, "caller-tr", "agent-a", "t-call", false).await;
    let target_ctx = seed_primary(&store, "target-tr", "agent-b", "t-seed", true).await;
    let source_ctx = session_ctx("source-tr", "alice", "ws-1", "agent-c");
    seed_run(
        &store,
        &source_ctx,
        "t-src",
        SessionTreeIdentity::Primary,
        false,
    )
    .await;
    finish_turn(
        &store,
        &source_ctx,
        "t-src",
        2,
        vec![make_message(
            "t-src",
            "src-msg",
            AgentMessageRole::Agent,
            vec![AgentMessageBlockContent::AssistantText(
                AgentAssistantText {
                    phase: AgentAssistantTextPhase::FinalAnswer,
                    text: "forward body".into(),
                },
            )],
        )],
    )
    .await;

    let limits = WorkerDeliveryLimits::default();
    let d_target = store
        .reserve_delivery(
            &client_text_req("alice", "tr-target", "target-tr", "target transient"),
            limits,
        )
        .await
        .unwrap();
    let d_caller = store
        .reserve_delivery(
            &tool_text_req(
                "alice",
                caller("caller-tr", "t-call", "agent-a"),
                "tr-call",
                WorkerDeliveryCausalOrigin::FreshTurn,
                "target-tr",
                "caller transient",
            ),
            limits,
        )
        .await
        .unwrap();
    let d_forward = store
        .reserve_delivery(
            &forward_req(
                WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "tr-fwd".into(),
                },
                "target-tr",
                "source-tr",
                "t-src",
                "src-msg",
            ),
            limits,
        )
        .await
        .unwrap();

    // Helper closure-style check: corrupt binding_json transiently for each of target, caller, forward.
    for (session_id, delivery_id) in [
        ("target-tr", &d_target.delivery_id),
        ("caller-tr", &d_caller.delivery_id),
        ("source-tr", &d_forward.delivery_id),
    ] {
        let saved_binding: String =
            sqlx::query_scalar("SELECT binding_json FROM sessions WHERE session_id = ?")
                .bind(session_id)
                .fetch_one(&store.pool)
                .await
                .unwrap();
        sqlx::query("UPDATE sessions SET binding_json = 'not-valid-json' WHERE session_id = ?")
            .bind(session_id)
            .execute(&store.pool)
            .await
            .unwrap();

        let err = store
            .prepare_delivery_admission(
                delivery_id,
                "alice",
                true,
                false,
                Ok(ctx_with_policy(None, None)),
            )
            .await
            .unwrap_err();
        assert!(!err.is_code(ErrorCode::PermissionDenied));
        assert_eq!(
            store
                .delivery_receipt(delivery_id, "alice")
                .await
                .unwrap()
                .unwrap()
                .status,
            WorkerDeliveryReceiptStatus::Pending,
            "transient decode failure for {session_id} must keep {delivery_id} pending"
        );

        // Restoring the valid row recovers cleanly to Ready.
        sqlx::query("UPDATE sessions SET binding_json = ? WHERE session_id = ?")
            .bind(&saved_binding)
            .bind(session_id)
            .execute(&store.pool)
            .await
            .unwrap();
    }

    // Forward source JSONL read failure also propagates as transient and keeps delivery Pending.
    let log_path = store.turn_log.path("source-tr", 0);
    let saved_log = std::fs::read(&log_path).unwrap();
    std::fs::write(&log_path, b"corrupt-jsonl-line\n").unwrap();
    let read_err = store
        .prepare_delivery_admission(
            &d_forward.delivery_id,
            "alice",
            true,
            false,
            Ok(ctx_with_policy(None, None)),
        )
        .await
        .unwrap_err();
    assert!(!read_err.is_code(ErrorCode::PermissionDenied));
    assert_eq!(
        store
            .delivery_receipt(&d_forward.delivery_id, "alice")
            .await
            .unwrap()
            .unwrap()
            .status,
        WorkerDeliveryReceiptStatus::Pending
    );
    std::fs::write(&log_path, saved_log).unwrap();

    // All three deliveries prepare Ready once transient conditions clear.
    for id in [
        &d_target.delivery_id,
        &d_caller.delivery_id,
        &d_forward.delivery_id,
    ] {
        let ready = store
            .prepare_delivery_admission(id, "alice", true, false, Ok(ctx_with_policy(None, None)))
            .await
            .unwrap();
        assert!(matches!(ready, WorkerDeliveryPreparationOutcome::Ready(_)));
        store
            .settle_delivery_submission_outcome(
                id,
                "alice",
                WorkerDeliverySubmissionOutcome::RestorePrepared,
            )
            .await
            .unwrap();
    }

    // Explicit denials (retiring caller, retiring forward source, retiring target) settle as Rejected.
    sqlx::query("UPDATE sessions SET retired = 1 WHERE session_id = ?")
        .bind(&caller_ctx.session_id)
        .execute(&store.pool)
        .await
        .unwrap();
    assert!(matches!(
        store
            .prepare_delivery_admission(
                &d_caller.delivery_id,
                "alice",
                true,
                false,
                Ok(ctx_with_policy(None, None)),
            )
            .await
            .unwrap(),
        WorkerDeliveryPreparationOutcome::Settled(WorkerDeliveryReceipt {
            status: WorkerDeliveryReceiptStatus::Rejected { .. },
            ..
        })
    ));

    sqlx::query("UPDATE sessions SET retired = 1 WHERE session_id = ?")
        .bind(&source_ctx.session_id)
        .execute(&store.pool)
        .await
        .unwrap();
    assert!(matches!(
        store
            .prepare_delivery_admission(
                &d_forward.delivery_id,
                "alice",
                true,
                false,
                Ok(ctx_with_policy(None, None)),
            )
            .await
            .unwrap(),
        WorkerDeliveryPreparationOutcome::Settled(WorkerDeliveryReceipt {
            status: WorkerDeliveryReceiptStatus::Rejected { .. },
            ..
        })
    ));

    sqlx::query("UPDATE sessions SET retired = 1 WHERE session_id = ?")
        .bind(&target_ctx.session_id)
        .execute(&store.pool)
        .await
        .unwrap();
    assert!(matches!(
        store
            .prepare_delivery_admission(
                &d_target.delivery_id,
                "alice",
                true,
                false,
                Ok(ctx_with_policy(None, None)),
            )
            .await
            .unwrap(),
        WorkerDeliveryPreparationOutcome::Settled(WorkerDeliveryReceipt {
            status: WorkerDeliveryReceiptStatus::Rejected { .. },
            ..
        })
    ));
}

#[tokio::test]
async fn partial_prepared_state_fails_reconcile_prepare_and_verify() {
    let (_dir, store) = open_store().await;
    let target = seed_primary(&store, "target", "agent-b", "t-seed", true).await;
    let receipt = store
        .reserve_delivery(
            &client_text_req("alice", "req-partial", "target", "partial state"),
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();
    let WorkerDeliveryPreparationOutcome::Ready(prep) = store
        .prepare_delivery_admission(
            &receipt.delivery_id,
            "alice",
            true,
            false,
            Ok(ctx_with_policy(None, None)),
        )
        .await
        .unwrap()
    else {
        panic!("expected Ready");
    };
    let params = prep.canonical_run_params();

    sqlx::query("UPDATE session_deliveries SET prepared_turn_id = NULL WHERE delivery_id = ?")
        .bind(&receipt.delivery_id)
        .execute(&store.pool)
        .await
        .unwrap();

    assert!(store
        .reconcile_delivery_committed(&receipt.delivery_id, "alice")
        .await
        .unwrap_err()
        .is_code(ErrorCode::InternalError));
    assert!(store
        .prepare_delivery_admission(
            &receipt.delivery_id,
            "alice",
            true,
            false,
            Ok(ctx_with_policy(None, None)),
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::InternalError));
    assert!(store
        .validate_delivery_admission(&target, &params)
        .await
        .unwrap_err()
        .is_code(ErrorCode::InternalError));
}

#[tokio::test]
async fn pre_start_contention_restores_prepared_with_other_active_turn_and_uncertain_clear_never_rejects(
) {
    let (_dir, store) = open_store().await;
    let target = seed_primary(&store, "target-busy-clear", "agent-b", "t-seed", true).await;
    let limits = WorkerDeliveryLimits::default();

    // 1. Prepare d1 (`submitting_uncertain`), then another Turn becomes active on target.
    let d1 = store
        .reserve_delivery(
            &client_text_req("alice", "req-prestart-busy", "target-busy-clear", "hello"),
            limits,
        )
        .await
        .unwrap();
    let WorkerDeliveryPreparationOutcome::Ready(_) = store
        .prepare_delivery_admission(
            &d1.delivery_id,
            "alice",
            true,
            false,
            Ok(ctx_with_policy(None, None)),
        )
        .await
        .unwrap()
    else {
        panic!("expected Ready");
    };

    // Another ordinary Turn occupies target (`active_turn_id = Some("t-other")`).
    seed_run(
        &store,
        &target,
        "t-other",
        SessionTreeIdentity::Primary,
        false,
    )
    .await;

    // Definite pre-start contention restores retryable `prepared` even while `t-other` is active.
    let pending = store
        .settle_delivery_submission_outcome(
            &d1.delivery_id,
            "alice",
            WorkerDeliverySubmissionOutcome::RestorePrepared,
        )
        .await
        .unwrap();
    assert_eq!(pending.status, WorkerDeliveryReceiptStatus::Pending);
    assert_eq!(
        store
            .delivery_prepared_ids(&d1.delivery_id)
            .await
            .unwrap()
            .unwrap()
            .submission_state,
        "prepared"
    );

    // Finish `t-other` and clear target (gen 0 -> 1): `d1` is cleanly Rejected, not stuck Pending.
    finish_turn(&store, &target, "t-other", 2, vec![]).await;
    store.clear(&target, 0).await.unwrap();
    let after_clear = store
        .prepare_delivery_admission(
            &d1.delivery_id,
            "alice",
            true,
            false,
            Ok(ctx_with_policy(None, None)),
        )
        .await
        .unwrap();
    assert!(matches!(
        after_clear,
        WorkerDeliveryPreparationOutcome::Settled(WorkerDeliveryReceipt {
            status: WorkerDeliveryReceiptStatus::Rejected { .. },
            ..
        })
    ));

    // 2. Truly uncertain submission (`submitting_uncertain`) across clear NEVER rejects or downgrades.
    let d2 = store
        .reserve_delivery(
            &client_text_req("alice", "req-unc-clear", "target-busy-clear", "uncertain"),
            limits,
        )
        .await
        .unwrap();
    let WorkerDeliveryPreparationOutcome::Ready(_) = store
        .prepare_delivery_admission(
            &d2.delivery_id,
            "alice",
            true,
            false,
            Ok(ctx_with_policy(None, None)),
        )
        .await
        .unwrap()
    else {
        panic!("expected Ready");
    };
    store.clear(&target, 1).await.unwrap();
    let kept_pending = store
        .settle_delivery_submission_outcome(
            &d2.delivery_id,
            "alice",
            WorkerDeliverySubmissionOutcome::RejectIfProvenAbsent {
                reason: "must not reject uncertain clear",
            },
        )
        .await
        .unwrap();
    assert_eq!(kept_pending.status, WorkerDeliveryReceiptStatus::Pending);
    assert_eq!(
        store
            .delivery_prepared_ids(&d2.delivery_id)
            .await
            .unwrap()
            .unwrap()
            .submission_state,
        "submitting_uncertain"
    );

    // 3. `latest_session_prepared_context` is bound to the requested generation, not `sessions.generation`.
    seed_run(
        &store,
        &target,
        "t-gen2-seed",
        SessionTreeIdentity::Primary,
        true,
    )
    .await;
    assert!(store
        .latest_session_prepared_context(&target.session_id, 2)
        .await
        .unwrap()
        .is_some());
    assert!(store
        .latest_session_prepared_context(&target.session_id, 0)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn deferred_context_error_runs_after_deterministic_invalidation_checks() {
    let (_dir, store) = open_store().await;
    let target = seed_primary(&store, "target-defer", "agent-b", "t-seed", true).await;
    let limits = WorkerDeliveryLimits::default();

    let d_cleared = store
        .reserve_delivery(
            &client_text_req("alice", "req-defer-clear", "target-defer", "cleared"),
            limits,
        )
        .await
        .unwrap();
    store.clear(&target, 0).await.unwrap();

    // Even when context/model resolution failed with ProviderUnavailable, deterministic
    // invalidation (target cleared) settles as Rejected first.
    let cleared_outcome = store
        .prepare_delivery_admission(
            &d_cleared.delivery_id,
            "alice",
            true,
            false,
            WorkerDeliveryContextResolution::DeferredError(TalosError::new(
                ErrorCode::ProviderUnavailable,
                "No default LLM configured.",
            )),
        )
        .await
        .unwrap();
    assert!(matches!(
        cleared_outcome,
        WorkerDeliveryPreparationOutcome::Settled(WorkerDeliveryReceipt {
            status: WorkerDeliveryReceiptStatus::Rejected { .. },
            ..
        })
    ));

    // When the delivery is still valid, the deferred error propagates and keeps it Pending.
    let d_valid = store
        .reserve_delivery(
            &client_text_req("alice", "req-defer-valid", "target-defer", "still valid"),
            limits,
        )
        .await
        .unwrap();
    let err = store
        .prepare_delivery_admission(
            &d_valid.delivery_id,
            "alice",
            true,
            false,
            WorkerDeliveryContextResolution::DeferredError(TalosError::new(
                ErrorCode::ProviderUnavailable,
                "No default LLM configured.",
            )),
        )
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::ProviderUnavailable));
    assert_eq!(
        store
            .delivery_receipt(&d_valid.delivery_id, "alice")
            .await
            .unwrap()
            .unwrap()
            .status,
        WorkerDeliveryReceiptStatus::Pending
    );
}
