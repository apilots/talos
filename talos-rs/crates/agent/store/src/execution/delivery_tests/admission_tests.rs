use super::*;
use agent_protocol::{
    AgentCommandIdentity, AgentContext, AgentExecutionCommand, AgentExecutionSettlement,
    AgentRunCheckpoint, AgentRunIntent, AgentRunParams,
};
use talos_agent_api::{
    AgentAssistantText, AgentAssistantTextPhase, AgentEvent, AgentEventPayload, AgentMessage,
    AgentMessageBlock, AgentMessageBlockContent, AgentMessageBlockStatus, AgentMessageRole,
    AgentMessageStatus, AgentRunMetrics, AgentTurnFailed, AgentTurnRef, AgentTurnStarted,
    AgentUserContent,
};
use talos_types::{IdempotentCommand, ModelRef, ModelSelection, SessionTreeIdentity};

fn default_prepared_context() -> WorkerDeliveryPreparedContext {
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

fn build_run_command(
    session: &AgentSessionContext,
    turn_id: &str,
    delivery_id: &str,
    text: &str,
    command: Option<AgentCommandIdentity>,
    prepared_at: i64,
) -> AgentExecutionCommand {
    AgentExecutionCommand::Run {
        params: Box::new(AgentRunParams {
            subagent_limit: None,
            command,
            automation_origin: None,
            delivery_input: Some(delivery_id.into()),
            context: AgentContext {
                tree_identity: SessionTreeIdentity::Primary,
                history_cursor: None,
                session: session.clone(),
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
            input: AgentMessage {
                message_id: delivery_id.into(),
                turn_id: turn_id.into(),
                role: AgentMessageRole::User,
                status: AgentMessageStatus::Completed,
                blocks: vec![AgentMessageBlock {
                    block_id: format!("{delivery_id}_block_0"),
                    status: AgentMessageBlockStatus::Completed,
                    content: AgentMessageBlockContent::UserContent(AgentUserContent::Text {
                        text: text.into(),
                    }),
                    started_at: prepared_at,
                    completed_at: Some(prepared_at),
                }],
                created_at: prepared_at,
                completed_at: Some(prepared_at),
            },
            intent: AgentRunIntent::Start,
        }),
    }
}

fn run_events(session_id: &str, turn_id: &str, cmd: &AgentExecutionCommand) -> Vec<AgentEvent> {
    let AgentExecutionCommand::Run { params } = cmd else {
        unreachable!()
    };
    let identity = AgentTurnRef::new(session_id, turn_id);
    vec![
        AgentEvent {
            identity: identity.clone(),
            sequence: 1,
            occurred_at: 1,
            payload: AgentEventPayload::TurnStarted(AgentTurnStarted {}),
        },
        AgentEvent {
            identity,
            sequence: 2,
            occurred_at: 1,
            payload: AgentEventPayload::MessageCompleted(params.input.clone()),
        },
    ]
}

async fn cancel_turn(store: &WorkerExecutionStore, session: &AgentSessionContext, turn_id: &str) {
    seed_run(store, session, turn_id, SessionTreeIdentity::Primary, false).await;
    let identity = AgentTurnRef::new(&session.session_id, turn_id);
    let failed = AgentEvent {
        identity,
        sequence: 2,
        occurred_at: 2,
        payload: AgentEventPayload::TurnFailed(AgentTurnFailed {
            error: TalosError::new(ErrorCode::Cancelled, "Cancelled by user.").to_api_error(),
            retryable: false,
        }),
    };
    store
        .append(
            session,
            vec![failed],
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
}

#[tokio::test]
async fn prepare_persists_non_expiring_ids_and_rejects_stale_or_mismatched_admissions() {
    let (_dir, store) = open_store().await;
    let target = seed_primary(&store, "target", "agent-b", "t-seed", true).await;
    let limits = WorkerDeliveryLimits::default();

    let receipt = store
        .reserve_delivery(
            &client_text_req("alice", "req-prep-1", "target", "deliver me"),
            limits,
        )
        .await
        .unwrap();

    let WorkerDeliveryPreparationOutcome::Ready(prepared) = store
        .prepare_delivery_admission(
            &receipt.delivery_id,
            "alice",
            true,
            false,
            Ok(default_prepared_context()),
        )
        .await
        .unwrap()
    else {
        panic!("expected Ready");
    };

    // Backdate prepared_at by 30 days (> ordinary 24h TTL): unresolved IDs must never expire.
    let old_ts = chrono::Utc::now().timestamp() - 30 * 24 * 3600;
    sqlx::query("UPDATE session_deliveries SET prepared_at = ? WHERE delivery_id = ?")
        .bind(old_ts)
        .bind(&receipt.delivery_id)
        .execute(&store.pool)
        .await
        .unwrap();

    // Proven absence on retry reuses the exact same prepared IDs without replacement.
    let WorkerDeliveryPreparationOutcome::Ready(retried) = store
        .prepare_delivery_admission(
            &receipt.delivery_id,
            "alice",
            true,
            false,
            Ok(default_prepared_context()),
        )
        .await
        .unwrap()
    else {
        panic!("expected Ready on retry");
    };
    assert_eq!(retried.turn_id, prepared.turn_id);
    assert_eq!(retried.command, prepared.command);
    assert_eq!(retried.input_id, prepared.input_id);
    assert_eq!(retried.prepared_at, old_ts);

    // Stale / mismatched submissions against prepared IDs are rejected before writing turn_admissions.
    let wrong_turn_cmd = build_run_command(
        &target,
        "stale-turn-id",
        &receipt.delivery_id,
        "deliver me",
        Some(prepared.command.clone()),
        retried.prepared_at,
    );
    assert!(store
        .admit(
            &target,
            &wrong_turn_cmd,
            run_events("target", "stale-turn-id", &wrong_turn_cmd),
            &checkpoint(2),
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));

    let mut wrong_cmd_identity = prepared.command.clone();
    wrong_cmd_identity.idempotency_key = "stale-key".into();
    let wrong_cmd = build_run_command(
        &target,
        &prepared.turn_id,
        &receipt.delivery_id,
        "deliver me",
        Some(wrong_cmd_identity),
        retried.prepared_at,
    );
    assert!(store
        .admit(
            &target,
            &wrong_cmd,
            run_events("target", &prepared.turn_id, &wrong_cmd),
            &checkpoint(2),
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));

    let no_cmd = build_run_command(
        &target,
        &prepared.turn_id,
        &receipt.delivery_id,
        "deliver me",
        None,
        retried.prepared_at,
    );
    assert!(store
        .admit(
            &target,
            &no_cmd,
            run_events("target", &prepared.turn_id, &no_cmd),
            &checkpoint(2),
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));

    // Exact match commits turn_admissions and session_deliveries atomically in one transaction.
    let exact_cmd = build_run_command(
        &target,
        &prepared.turn_id,
        &receipt.delivery_id,
        "deliver me",
        Some(prepared.command.clone()),
        retried.prepared_at,
    );
    store
        .admit(
            &target,
            &exact_cmd,
            run_events("target", &prepared.turn_id, &exact_cmd),
            &checkpoint(2),
        )
        .await
        .unwrap();

    let settled = store
        .delivery_receipt(&receipt.delivery_id, "alice")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        settled.status,
        WorkerDeliveryReceiptStatus::Admitted {
            turn: AgentTurnRef::new("target", &prepared.turn_id),
        }
    );
    assert!(store
        .pending_deliveries_for_target("target", "alice")
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn reconcile_recovers_committed_evidence_before_rejecting_and_protects_uncertain_clear() {
    let (_dir, store) = open_store().await;
    let target = seed_primary(&store, "target", "agent-b", "t-seed", true).await;
    let limits = WorkerDeliveryLimits::default();

    // Case 1: Committed admission in turn_admissions while session_deliveries still says pending
    // (simulating lost ACK), even if a later cancellation or policy denial happened!
    let r1 = store
        .reserve_delivery(
            &client_text_req("alice", "req-lost-ack", "target", "lost ack"),
            limits,
        )
        .await
        .unwrap();
    let WorkerDeliveryPreparationOutcome::Ready(prep1) = store
        .prepare_delivery_admission(
            &r1.delivery_id,
            "alice",
            true,
            false,
            Ok(default_prepared_context()),
        )
        .await
        .unwrap()
    else {
        panic!("expected Ready");
    };
    let cmd1 = build_run_command(
        &target,
        &prep1.turn_id,
        &r1.delivery_id,
        "lost ack",
        Some(prep1.command.clone()),
        prep1.prepared_at,
    );
    store
        .admit(
            &target,
            &cmd1,
            run_events("target", &prep1.turn_id, &cmd1),
            &checkpoint(2),
        )
        .await
        .unwrap();
    // Simulate uncommitted receipt row while turn_admissions + agent_events committed.
    sqlx::query(
        "UPDATE session_deliveries
         SET status = 'pending', admitted_turn_id = NULL, submission_state = 'submitting_uncertain'
         WHERE delivery_id = ?",
    )
    .bind(&r1.delivery_id)
    .execute(&store.pool)
    .await
    .unwrap();
    finish_turn(&store, &target, &prep1.turn_id, 3, vec![]).await;
    cancel_turn(&store, &target, "later-cancel").await;

    // Even with policy denial + later cancellation, existing committed evidence wins!
    let reconciled = store
        .prepare_delivery_admission(
            &r1.delivery_id,
            "alice",
            true,
            false,
            Err("Target Agent is disabled.".into()),
        )
        .await
        .unwrap();
    assert_eq!(
        reconciled,
        WorkerDeliveryPreparationOutcome::Settled(WorkerDeliveryReceipt {
            status: WorkerDeliveryReceiptStatus::Admitted {
                turn: AgentTurnRef::new("target", &prep1.turn_id),
            },
            ..r1.clone()
        })
    );

    // Case 2: Uncertain admission across clear stays pending without rejection or resubmission.
    let r2 = store
        .reserve_delivery(
            &client_text_req("alice", "req-uncertain-clear", "target", "uncertain"),
            limits,
        )
        .await
        .unwrap();
    let WorkerDeliveryPreparationOutcome::Ready(_) = store
        .prepare_delivery_admission(
            &r2.delivery_id,
            "alice",
            true,
            false,
            Ok(default_prepared_context()),
        )
        .await
        .unwrap()
    else {
        panic!("expected Ready");
    };
    store.clear(&target, 0).await.unwrap();
    let after_clear = store
        .prepare_delivery_admission(
            &r2.delivery_id,
            "alice",
            true,
            false,
            Ok(default_prepared_context()),
        )
        .await
        .unwrap();
    assert!(matches!(
        after_clear,
        WorkerDeliveryPreparationOutcome::Pending(ref receipt) if receipt.status == WorkerDeliveryReceiptStatus::Pending
    ));
    let reopened = WorkerExecutionStore::open(&_dir.path().join("worker.sqlite"))
        .await
        .unwrap();
    let after_restart = reopened
        .prepare_delivery_admission(
            &r2.delivery_id,
            "alice",
            true,
            false,
            Ok(default_prepared_context()),
        )
        .await
        .unwrap();
    assert_eq!(after_restart, after_clear);
    if let Some(output) = std::env::var_os("TALOS_DELIVERY_TRACE_DIR") {
        let ids = reopened
            .delivery_prepared_ids(&r2.delivery_id)
            .await
            .unwrap()
            .unwrap();
        let trace = serde_json::json!({"scenario":"uncertain admission across clear remains pending", "deliveryId":r2.delivery_id,
            "messageId":r2.message_id, "status":"pending", "targetGeneration":r2.target_generation,
            "currentTargetGeneration":reopened.current_generation("target").await.unwrap(), "commandKey":ids.command_key,"turnId":ids.turn_id,"inputId":ids.input_id,"submissionState":ids.submission_state});
        std::fs::create_dir_all(&output).unwrap();
        std::fs::write(
            std::path::Path::new(&output).join("uncertain-pending.json"),
            serde_json::to_vec_pretty(&trace).unwrap(),
        )
        .unwrap();
    }
}

#[tokio::test]
async fn rechecks_enforce_cancellations_even_after_later_success_caller_and_forward_scope() {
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
                    text: "forward body".into(),
                },
            )],
        )],
    )
    .await;

    let limits = WorkerDeliveryLimits::default();
    let d_cancel = store
        .reserve_delivery(
            &client_text_req("alice", "c-cancel", "target", "cancelled"),
            limits,
        )
        .await
        .unwrap();

    // Cancelled Turn followed by a later successful Turn on target still rejects d_cancel!
    cancel_turn(&store, &target_ctx, "t-cancelled").await;
    seed_run(
        &store,
        &target_ctx,
        "t-success",
        SessionTreeIdentity::Primary,
        true,
    )
    .await;

    let cancel_outcome = store
        .prepare_delivery_admission(
            &d_cancel.delivery_id,
            "alice",
            true,
            false,
            Ok(default_prepared_context()),
        )
        .await
        .unwrap();
    assert!(matches!(
        cancel_outcome,
        WorkerDeliveryPreparationOutcome::Settled(WorkerDeliveryReceipt {
            status: WorkerDeliveryReceiptStatus::Rejected { .. },
            ..
        })
    ));

    // Fresh authorization after that cancellation works, even after caller Turn ends!
    let d_fresh = store
        .reserve_delivery(
            &tool_text_req(
                "alice",
                caller("caller", "t-call", "agent-a"),
                "call-fresh",
                WorkerDeliveryCausalOrigin::FreshTurn,
                "target",
                "fresh ok",
            ),
            limits,
        )
        .await
        .unwrap();
    finish_turn(&store, &caller_ctx, "t-call", 2, vec![]).await;

    let fresh_outcome = store
        .prepare_delivery_admission(
            &d_fresh.delivery_id,
            "alice",
            true,
            false,
            Ok(default_prepared_context()),
        )
        .await
        .unwrap();
    assert!(matches!(
        fresh_outcome,
        WorkerDeliveryPreparationOutcome::Ready(_)
    ));

    // Clearing forward source rejects pending forward delivery.
    let d_fwd = store
        .reserve_delivery(
            &forward_req(
                WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "c-fwd".into(),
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
    store.clear(&source_ctx, 0).await.unwrap();
    let fwd_outcome = store
        .prepare_delivery_admission(
            &d_fwd.delivery_id,
            "alice",
            true,
            false,
            Ok(default_prepared_context()),
        )
        .await
        .unwrap();
    assert!(matches!(
        fwd_outcome,
        WorkerDeliveryPreparationOutcome::Settled(WorkerDeliveryReceipt {
            status: WorkerDeliveryReceiptStatus::Rejected { .. },
            ..
        })
    ));

    // Busy target remains Pending without starting or rejecting d_fresh.
    // While still submitting_uncertain and !handoff_ready, absence cannot be proven so it stays submitting_uncertain.
    let busy_uncertain = store
        .prepare_delivery_admission(
            &d_fresh.delivery_id,
            "alice",
            false,
            true,
            Ok(default_prepared_context()),
        )
        .await
        .unwrap();
    assert!(matches!(
        busy_uncertain,
        WorkerDeliveryPreparationOutcome::Pending(ref r) if r.status == WorkerDeliveryReceiptStatus::Pending
    ));
    let prep_ids = store
        .delivery_prepared_ids(&d_fresh.delivery_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(prep_ids.submission_state, "submitting_uncertain");
    assert_eq!(
        prep_ids.command_key.as_deref(),
        Some(format!("delivery:{}", d_fresh.delivery_id).as_str())
    );

    // Settling a busy pre-admission rejection downgrades submitting_uncertain -> prepared while keeping all IDs.
    let settled_busy = store
        .settle_delivery_submission_outcome(
            &d_fresh.delivery_id,
            "alice",
            WorkerDeliverySubmissionOutcome::RestorePrepared,
        )
        .await
        .unwrap();
    assert_eq!(settled_busy.status, WorkerDeliveryReceiptStatus::Pending);
    let prep_ids = store
        .delivery_prepared_ids(&d_fresh.delivery_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(prep_ids.submission_state, "prepared");
    assert_eq!(
        prep_ids.command_key.as_deref(),
        Some(format!("delivery:{}", d_fresh.delivery_id).as_str())
    );
    let _ = IdempotentCommand::TurnSubmission;
}

#[tokio::test]
async fn prepare_propagates_corrupt_forward_source_without_false_rejection() {
    let (_dir, store) = open_store().await;
    let _target = seed_primary(&store, "target-fwd", "agent-b", "t-tgt", true).await;
    let source = seed_primary(&store, "source-fwd", "agent-a", "t-src", false).await;
    finish_turn(
        &store,
        &source,
        "t-src",
        2,
        vec![make_message(
            "t-src",
            "src-msg-corrupt",
            AgentMessageRole::Agent,
            vec![AgentMessageBlockContent::AssistantText(
                AgentAssistantText {
                    phase: AgentAssistantTextPhase::FinalAnswer,
                    text: "hello forward".into(),
                },
            )],
        )],
    )
    .await;

    let d_fwd = store
        .reserve_delivery(
            &forward_req(
                WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "c-fwd-corrupt".into(),
                },
                "target-fwd",
                "source-fwd",
                "t-src",
                "src-msg-corrupt",
            ),
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();

    // Corrupt the forward source index range so reading the committed JSONL log fails
    // with an internal/corrupt error rather than definitive absence.
    sqlx::query(
        "UPDATE agent_events
         SET body_offset = 999999999
         WHERE session_id = 'source-fwd' AND message_id = 'src-msg-corrupt'",
    )
    .execute(&store.pool)
    .await
    .unwrap();

    let err = store
        .prepare_delivery_admission(
            &d_fwd.delivery_id,
            "alice",
            true,
            false,
            Ok(default_prepared_context()),
        )
        .await
        .expect_err("corrupt forward source log must propagate internal error");
    assert!(err.is_code(ErrorCode::InternalError));

    // Delivery must remain Pending, never falsely rejected!
    let receipt = store
        .delivery_receipt(&d_fwd.delivery_id, "alice")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(receipt.status, WorkerDeliveryReceiptStatus::Pending);
}
