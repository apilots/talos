use super::test_support::harness_fixture;
use std::sync::atomic::Ordering;

use crate::{AgentCapabilities, AgentRunSettlement};
use talos_agent_api::{
    AgentEvent, AgentEventPayload, AgentMessageBlock, AgentMessageBlockContent,
    AgentMessageBlockStatus, AgentTurnRef, AgentUserContent,
};

use super::test_support::{input_params, interrupt_params, run_params, FakeMode, FakeProvider};

#[tokio::test]
async fn start_waits_for_durable_admission_permit() {
    let provider = FakeProvider::new(FakeMode::Release);
    let (_journal_directory, harness) = harness_fixture(provider.clone()).await;
    let identity = AgentTurnRef::new("session-1", "turn-1");
    let execution = harness
        .start(run_params(identity.clone(), "message-1"))
        .await
        .expect("admit run");

    assert!(!provider.started.load(Ordering::Acquire));
    assert_eq!(
        execution
            .admission
            .events
            .iter()
            .map(|event| event.sequence)
            .collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    execution
        .admission
        .permit
        .consume()
        .await
        .expect("start Provider");
    provider.wait_started().await;
    provider.release.notify_waiters();

    let settlement = execution.settlement.recv().await.expect("settle run");
    assert!(matches!(settlement, AgentRunSettlement::Finished { .. }));
    assert!(!harness.inner.active.contains_key(&identity.session_id));
}

#[tokio::test]
async fn provider_failure_closes_open_output_before_terminal_settlement() {
    let (_journal_directory, harness) =
        harness_fixture(FakeProvider::new(FakeMode::OpenThenFail)).await;
    let identity = AgentTurnRef::new("session-1", "turn-open-failure");
    let (mut progress, settlement) = harness.begin_turn(identity).await;
    let mut payloads = Vec::new();
    while let Some(event) = progress.recv().await {
        payloads.push(event.payload);
    }
    let settlement = settlement
        .recv()
        .await
        .expect("failed Provider must settle canonically");

    assert!(matches!(
        payloads.as_slice(),
        [
            AgentEventPayload::MessageStarted(_),
            AgentEventPayload::MessageBlockStarted(_),
            AgentEventPayload::MessageBlockCompleted(completed),
            AgentEventPayload::MessageCompleted(message),
        ] if completed.block.status == talos_agent_api::AgentMessageBlockStatus::Failed
            && message.status == talos_agent_api::AgentMessageStatus::Failed
    ));
    if let AgentRunSettlement::Finished { result, .. } = &settlement {
        let error = result
            .as_ref()
            .expect_err("failed settlement retains its cause");
        let source = std::error::Error::source(error)
            .and_then(|source| source.downcast_ref::<std::io::Error>())
            .expect("original Provider source survives terminal settlement");
        assert_eq!(source.to_string(), "provider transport disconnected");
        assert_eq!(
            error.backtrace().status(),
            std::backtrace::BacktraceStatus::Captured
        );
    }
    assert!(matches!(
        settlement,
        AgentRunSettlement::Finished {
            event: AgentEvent {
                payload: AgentEventPayload::TurnFailed(_),
                ..
            },
            ..
        }
    ));
}

#[tokio::test]
async fn fresh_rich_input_is_rejected_before_provider_admission() {
    let provider = FakeProvider::new(FakeMode::Release);
    let (_journal_directory, harness) = harness_fixture(provider.clone()).await;
    let identity = AgentTurnRef::new("session-1", "turn-rich-input");
    let mut params = run_params(identity, "message-1");
    params.input.blocks.push(AgentMessageBlock {
        block_id: "block-file".to_string(),
        status: AgentMessageBlockStatus::Completed,
        content: AgentMessageBlockContent::UserContent(AgentUserContent::File {
            file_id: "file-1".to_string(),
        }),
        started_at: 1,
        completed_at: Some(1),
    });

    let error = match harness.start(params).await {
        Ok(_) => panic!("undeclared rich input must fail before Provider admission"),
        Err(error) => error,
    };

    assert_eq!(error.error_code(), talos_error::ErrorCode::InvalidRequest);
    assert!(!provider.started.load(Ordering::Acquire));
}

#[tokio::test]
async fn running_input_requires_dynamic_input_before_delivery() {
    let provider = FakeProvider::new(FakeMode::Input).with_capabilities(AgentCapabilities {
        durable_continuation: true,
        ..AgentCapabilities::default()
    });
    let (_journal_directory, harness) = harness_fixture(provider.clone()).await;
    let identity = AgentTurnRef::new("session-1", "turn-dynamic-input");
    let (_progress, settlement) = harness.begin_turn(identity.clone()).await;
    provider.wait_started().await;

    let error = match harness
        .submit_input(input_params(&identity, "message-2"))
        .await
    {
        Ok(_) => panic!("undeclared dynamic input must be rejected"),
        Err(error) => error,
    };
    harness
        .interrupt(interrupt_params(identity))
        .await
        .expect("test invocation should interrupt");
    settlement
        .recv()
        .await
        .expect("interrupted invocation should settle");

    assert_eq!(error.error_code(), talos_error::ErrorCode::InvalidRequest);
    assert!(!provider.input_received.load(Ordering::Acquire));
}

#[tokio::test]
async fn interrupt_wins_over_pending_input_delivery_failure() {
    let provider = FakeProvider::new(FakeMode::PendingInput);
    let (_journal_directory, harness) = harness_fixture(provider.clone()).await;
    let identity = AgentTurnRef::new("session-1", "turn-pending-input");
    let (_progress, settlement) = harness.begin_turn(identity.clone()).await;
    provider.wait_started().await;

    let admission = harness
        .submit_input(input_params(&identity, "message-2"))
        .await
        .expect("pending input should be admitted");
    let delivery = tokio::spawn(admission.permit.consume());
    while !provider.input_received.load(Ordering::Acquire) {
        tokio::task::yield_now().await;
    }

    harness
        .interrupt(interrupt_params(identity))
        .await
        .expect("test invocation should interrupt");
    let settlement = settlement
        .recv()
        .await
        .expect("interrupted invocation should settle");
    let _ = delivery.await;

    assert!(matches!(
        settlement,
        AgentRunSettlement::Finished {
            event: AgentEvent {
                payload: AgentEventPayload::TurnFailed(ref failure),
                ..
            },
            ..
        } if failure.error.code == talos_error::ErrorCode::Cancelled
    ));
}

#[tokio::test]
async fn interrupt_reclaims_a_concurrent_waiting_result_before_failure() {
    let provider = FakeProvider::new(FakeMode::WaitingOnInterrupt);
    let (_journal, harness) = harness_fixture(provider.clone()).await;
    let identity = AgentTurnRef::new("session-1", "approval-race");
    let (_events, settlement) = harness.begin_turn(identity.clone()).await;
    provider.wait_started().await;
    harness.interrupt(interrupt_params(identity)).await.unwrap();
    assert!(matches!(
        settlement.recv().await.unwrap(),
        AgentRunSettlement::Finished { result: Err(error), .. }
            if error.is_code(talos_error::ErrorCode::Cancelled)
    ));
    assert!(provider.waiting_cancelled.load(Ordering::Acquire));
}

#[tokio::test]
async fn waiting_result_requires_an_advertised_user_action() {
    let provider = FakeProvider::new(FakeMode::Waiting).with_capabilities(AgentCapabilities {
        dynamic_input: true,
        ..AgentCapabilities::default()
    });
    let (_journal_directory, harness) = harness_fixture(provider).await;
    let identity = AgentTurnRef::new("session-1", "turn-waiting-capability");
    let (_progress, settlement) = harness.begin_turn(identity).await;

    let settlement = settlement
        .recv()
        .await
        .expect("unsupported waiting result must settle as failure");

    assert!(matches!(
        settlement,
        AgentRunSettlement::Finished {
            event: AgentEvent {
                payload: AgentEventPayload::TurnFailed(_),
                ..
            },
            ..
        }
    ));
}

#[tokio::test]
async fn harness_delivery_roundtrip_replay_and_negative_validation() {
    use crate::harness::test_support::{deliver_input, response_params, start_live};
    use agent_protocol::{AgentSessionEventsParams, MAX_EXECUTION_PAGE_EVENTS};
    use talos_agent_api::{
        AgentMessageBlock, AgentMessageBlockContent, AgentMessageBlockStatus, AgentUserContent,
    };
    use talos_agent_store::{
        WorkerDeliveryInput, WorkerDeliveryLimits, WorkerDeliveryRequester,
        WorkerDeliveryReservationRequest,
    };

    let provider = FakeProvider::new(FakeMode::Release).with_capabilities(AgentCapabilities {
        rich_input: vec![
            crate::AgentUserContentKind::SkillSelection,
            crate::AgentUserContentKind::File,
        ],
        dynamic_input: true,
        user_actions: vec![
            crate::AgentUserActionKind::Question,
            crate::AgentUserActionKind::SandboxApproval,
        ],
        durable_continuation: true,
        context_compaction: true,
        native_sessions: false,
    });
    let (_dir, harness) = harness_fixture(provider.clone()).await;
    let store = harness.inner.execution_store.clone();

    fn text_block(block_id: &str, text: &str) -> AgentMessageBlock {
        AgentMessageBlock {
            block_id: block_id.into(),
            status: AgentMessageBlockStatus::Completed,
            content: AgentMessageBlockContent::UserContent(AgentUserContent::Text {
                text: text.into(),
            }),
            started_at: 1,
            completed_at: Some(1),
        }
    }

    // 1. Old/no-origin Turn roundtrips with delivery_input = None (and seeds Primary session-1).
    let ordinary_id = AgentTurnRef::new("session-1", "turn-ordinary");
    let (_progress, ordinary_settlement) = start_live(
        &harness,
        &provider,
        run_params(ordinary_id.clone(), "ordinary-msg"),
    )
    .await;
    provider.release.notify_one();
    assert!(matches!(
        ordinary_settlement.recv().await.unwrap(),
        AgentRunSettlement::Finished { result: Ok(()), .. }
    ));

    // Seed session-2 and user-2 sessions for cross-session / cross-account checks.
    let mut session2_params = run_params(AgentTurnRef::new("session-2", "seed-s2"), "seed-s2-msg");
    session2_params.context.session.session_id = "session-2".into();
    provider.started.store(false, Ordering::Release);
    let (_p2, s2_settle) = start_live(&harness, &provider, session2_params).await;
    provider.release.notify_one();
    assert!(matches!(
        s2_settle.recv().await.unwrap(),
        AgentRunSettlement::Finished { result: Ok(()), .. }
    ));

    let mut user2_params = run_params(AgentTurnRef::new("session-user2", "seed-u2"), "seed-u2-msg");
    user2_params.context.session.session_id = "session-user2".into();
    user2_params.context.session.workspace.user_id = "user-2".into();
    provider.started.store(false, Ordering::Release);
    let (_pu2, u2_settle) = start_live(&harness, &provider, user2_params).await;
    provider.release.notify_one();
    assert!(matches!(
        u2_settle.recv().await.unwrap(),
        AgentRunSettlement::Finished { result: Ok(()), .. }
    ));

    // Reserve real deliveries against execution_store.
    let receipt = store
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: "user-1".into(),
                    client_request_id: "harness-req-1".into(),
                },
                target_session_id: "session-1".into(),
                input: WorkerDeliveryInput::Text {
                    text: "delivered hello".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();
    let other_receipt = store
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: "user-1".into(),
                    client_request_id: "harness-req-2".into(),
                },
                target_session_id: "session-1".into(),
                input: WorkerDeliveryInput::Text {
                    text: "second delivery".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();
    let session2_receipt = store
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: "user-1".into(),
                    client_request_id: "harness-req-s2".into(),
                },
                target_session_id: "session-2".into(),
                input: WorkerDeliveryInput::Text {
                    text: "for session 2".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();
    let user2_receipt = store
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: "user-2".into(),
                    client_request_id: "harness-req-u2".into(),
                },
                target_session_id: "session-user2".into(),
                input: WorkerDeliveryInput::Text {
                    text: "for user 2".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();

    // 2. Delivery Turn roundtrips with real reserved delivery_id and authorized text.
    provider.started.store(false, Ordering::Release);
    let prepared_ctx = talos_agent_store::WorkerDeliveryPreparedContext {
        history_cursor: None,
        project_id: None,
        working_directory: None,
        environment: None,
        model: None,
        model_selection: talos_types::ModelSelection::without_reasoning(talos_types::ModelRef {
            provider: "test".into(),
            id: "model".into(),
        }),
        permission_mode: Some(talos_types::UserPermissionMode::FullAccess),
    };
    let talos_agent_store::WorkerDeliveryPreparationOutcome::Ready(prepared_delivery) = store
        .prepare_delivery_admission(
            &receipt.delivery_id,
            "user-1",
            true,
            false,
            Ok(prepared_ctx.clone()),
        )
        .await
        .unwrap()
    else {
        panic!("expected Ready for receipt");
    };
    let delivery_id = AgentTurnRef::new("session-1", &prepared_delivery.turn_id);
    let delivery_params = prepared_delivery.canonical_run_params();
    let (_progress, delivery_settlement) =
        start_live(&harness, &provider, delivery_params.clone()).await;
    provider.release.notify_one();
    assert!(matches!(
        delivery_settlement.recv().await.unwrap(),
        AgentRunSettlement::Finished { result: Ok(()), .. }
    ));

    assert_eq!(
        *provider.delivery_inputs.lock().unwrap(),
        vec![None, None, None, Some(receipt.delivery_id.clone())]
    );

    // Committed replay emits delivery_input only on the User MessageCompleted fact (seq = 5)
    // and roundtrips protobuf page encoding/validation.
    let page = store
        .read_events(AgentSessionEventsParams {
            session: delivery_params.context.session.clone(),
            after_cursor: None,
            limit: MAX_EXECUTION_PAGE_EVENTS,
        })
        .await
        .unwrap();
    let pb_page = agent_protocol::execution_events_pb::encode_page(page.clone()).unwrap();
    assert_eq!(
        agent_protocol::execution_events_pb::decode_page(pb_page).unwrap(),
        page
    );
    let delivery_facts: Vec<_> = page
        .events
        .iter()
        .filter(|fact| fact.event.identity == delivery_id)
        .collect();
    assert_eq!(delivery_facts.len(), 6);
    assert_eq!(delivery_facts[0].delivery_input, None);
    assert_eq!(delivery_facts[1].delivery_input, None);
    assert_eq!(delivery_facts[2].delivery_input, None);
    assert_eq!(delivery_facts[3].delivery_input, None);
    assert_eq!(delivery_facts[4].event.sequence, 5);
    assert_eq!(
        delivery_facts[4].delivery_input.as_deref(),
        Some(receipt.delivery_id.as_str())
    );
    assert_eq!(delivery_facts[5].delivery_input, None);

    let ordinary_facts: Vec<_> = page
        .events
        .iter()
        .filter(|fact| fact.event.identity == ordinary_id)
        .collect();
    assert!(ordinary_facts
        .iter()
        .all(|fact| fact.delivery_input.is_none()));

    // Idempotent replay with same delivery_input succeeds; changed delivery_input conflicts.
    let replay_exec = harness.start(delivery_params.clone()).await.unwrap();
    assert_eq!(replay_exec.admission.events.len(), 5);
    let mut changed = delivery_params.clone();
    changed.delivery_input = Some(other_receipt.delivery_id.clone());
    changed.input.message_id = other_receipt.delivery_id.clone();
    changed.input.blocks = vec![text_block("b-deliv", "second delivery")];
    assert!(harness
        .start(changed)
        .await
        .err()
        .expect("changed delivery_input under same command key must fail")
        .is_code(talos_error::ErrorCode::IdempotencyConflict));

    // 3. Negative cases before admission (never reach Provider).
    // Direct unprepared reservation call is rejected before reaching Provider.
    let mut unprepared = run_params(
        AgentTurnRef::new("session-1", "turn-unprepared"),
        &other_receipt.delivery_id,
    );
    unprepared.delivery_input = Some(other_receipt.delivery_id.clone());
    unprepared.input.blocks = vec![text_block("b-unprep", "second delivery")];
    assert_eq!(
        harness.start(unprepared).await.err().unwrap().error_code(),
        talos_error::ErrorCode::Conflict
    );

    // Prepare remaining negative fixtures legitimately before tampering text/target/account.
    let talos_agent_store::WorkerDeliveryPreparationOutcome::Ready(prep_other) = store
        .prepare_delivery_admission(
            &other_receipt.delivery_id,
            "user-1",
            true,
            false,
            Ok(prepared_ctx.clone()),
        )
        .await
        .unwrap()
    else {
        panic!("expected Ready for other_receipt");
    };
    let talos_agent_store::WorkerDeliveryPreparationOutcome::Ready(prep_s2) = store
        .prepare_delivery_admission(
            &session2_receipt.delivery_id,
            "user-1",
            true,
            false,
            Ok(prepared_ctx.clone()),
        )
        .await
        .unwrap()
    else {
        panic!("expected Ready for session2_receipt");
    };
    let talos_agent_store::WorkerDeliveryPreparationOutcome::Ready(prep_u2) = store
        .prepare_delivery_admission(
            &user2_receipt.delivery_id,
            "user-2",
            true,
            false,
            Ok(prepared_ctx),
        )
        .await
        .unwrap()
    else {
        panic!("expected Ready for user2_receipt");
    };

    // Forged delivery_id (not reserved) rejected.
    let mut forged = run_params(AgentTurnRef::new("session-1", "turn-forged"), "forged-id");
    forged.delivery_input = Some("forged-id".into());
    forged.input.blocks = vec![text_block("b-forged", "forged text")];
    assert_eq!(
        harness.start(forged).await.err().unwrap().error_code(),
        talos_error::ErrorCode::InvalidRequest
    );

    // Mismatched text rejected.
    let mut bad_text = prep_other.canonical_run_params();
    bad_text.input.blocks[0].content =
        AgentMessageBlockContent::UserContent(AgentUserContent::Text {
            text: "tampered text".into(),
        });
    assert_eq!(
        harness.start(bad_text).await.err().unwrap().error_code(),
        talos_error::ErrorCode::InvalidRequest
    );

    // Wrong target session rejected.
    let mut wrong_target = prep_s2.canonical_run_params();
    wrong_target.context.session.session_id = "session-1".into();
    assert_eq!(
        harness
            .start(wrong_target)
            .await
            .err()
            .unwrap()
            .error_code(),
        talos_error::ErrorCode::PermissionDenied
    );

    // Wrong account rejected.
    let mut wrong_account = prep_u2.canonical_run_params();
    wrong_account.context.session.session_id = "session-1".into();
    wrong_account.context.session.workspace.user_id = "user-1".into();
    assert_eq!(
        harness
            .start(wrong_account)
            .await
            .err()
            .unwrap()
            .error_code(),
        talos_error::ErrorCode::PermissionDenied
    );

    // Reuse of already-admitted delivery_id by a second Turn (different command key) rejected.
    let mut duplicate = run_params(
        AgentTurnRef::new("session-1", "turn-duplicate"),
        &receipt.delivery_id,
    );
    duplicate.delivery_input = Some(receipt.delivery_id.clone());
    duplicate.input.blocks = vec![text_block("b-dup", "delivered hello")];
    duplicate.command = Some(agent_protocol::AgentCommandIdentity {
        command: talos_types::IdempotentCommand::TurnSubmission,
        idempotency_key: "different-key".into(),
        request_id: "req-dup".into(),
    });
    assert_eq!(
        harness.start(duplicate).await.err().unwrap().error_code(),
        talos_error::ErrorCode::Conflict
    );

    // RPC-decoded RunParams (simulating Coordinator -> Worker RPC ingress) validates against Worker reservation!
    let rpc_config = talos_config::Config::default().with_workspace_definition(
        talos_config::WorkspaceDefinition::new("workspace-1", "/tmp/workspace-1"),
    );
    let rpc_workspace = rpc_config
        .resolve_workspace("workspace-1", "user-1")
        .unwrap();
    let mut rpc_seed = run_params(AgentTurnRef::new("session-rpc", "seed-rpc"), "seed-rpc-msg");
    rpc_seed.context.session.session_id = "session-rpc".into();
    rpc_seed.context.session.workspace = rpc_workspace.clone();
    provider.started.store(false, Ordering::Release);
    let (_prpc, rpc_seed_settle) = start_live(&harness, &provider, rpc_seed).await;
    provider.release.notify_one();
    assert!(matches!(
        rpc_seed_settle.recv().await.unwrap(),
        AgentRunSettlement::Finished { result: Ok(()), .. }
    ));
    let calls_before_rpc = provider.delivery_inputs.lock().unwrap().len();

    let mut rpc_forged = run_params(
        AgentTurnRef::new("session-rpc", "turn-rpc-forged"),
        "rpc-forged",
    );
    rpc_forged.context.session.session_id = "session-rpc".into();
    rpc_forged.context.session.workspace = rpc_workspace.clone();
    rpc_forged.delivery_input = Some("rpc-forged".into());
    rpc_forged.input.blocks = vec![text_block("b-rpc", "rpc forged")];
    let rpc_wire = agent_protocol::harness_pb::encode_run_params(rpc_forged).unwrap();
    let decoded_rpc_forged =
        agent_protocol::harness_pb::decode_run_params(rpc_wire, &rpc_config).unwrap();
    assert_eq!(
        harness
            .start(decoded_rpc_forged)
            .await
            .err()
            .unwrap()
            .error_code(),
        talos_error::ErrorCode::InvalidRequest
    );
    assert_eq!(
        provider.delivery_inputs.lock().unwrap().len(),
        calls_before_rpc
    );

    // Dual origin rejected.
    let mut dual = run_params(
        AgentTurnRef::new("session-1", "turn-bad-1"),
        "delivery-bad-1",
    );
    dual.delivery_input = Some("delivery-bad-1".into());
    dual.input.blocks = vec![text_block("b-dual", "dual")];
    dual.automation_origin = Some(talos_types::AutomationTurnOrigin::Goal {
        goal_id: "g".into(),
        objective_revision: 1,
    });
    assert!(harness.start(dual).await.is_err());

    // Wrong message_id rejected.
    let mut wrong_id = run_params(AgentTurnRef::new("session-1", "turn-bad-2"), "wrong-msg-id");
    wrong_id.delivery_input = Some("delivery-bad-2".into());
    wrong_id.input.blocks = vec![text_block("b-wrong", "wrong")];
    assert!(harness.start(wrong_id).await.is_err());

    // Pending action intent rejected.
    let mut bad_action = response_params(
        AgentTurnRef::new("session-1", "turn-bad-3"),
        "delivery-bad-3",
        "action-1",
    );
    bad_action.delivery_input = Some("delivery-bad-3".into());
    assert!(harness.start(bad_action).await.is_err());

    // Goal/Loop SkillSelection rejected.
    let mut bad_skill = run_params(
        AgentTurnRef::new("session-1", "turn-bad-4"),
        "delivery-bad-4",
    );
    bad_skill.delivery_input = Some("delivery-bad-4".into());
    bad_skill.input.blocks = vec![AgentMessageBlock {
        block_id: "b-skill".into(),
        status: AgentMessageBlockStatus::Completed,
        content: AgentMessageBlockContent::UserContent(AgentUserContent::SkillSelection {
            name: "goal".into(),
            path: "/system/goal/SKILL.md".into(),
        }),
        started_at: 1,
        completed_at: Some(1),
    }];
    assert!(harness.start(bad_skill).await.is_err());

    assert_eq!(
        provider.delivery_inputs.lock().unwrap().len(),
        calls_before_rpc
    );

    // 4. Late steer on an ordinary Turn cannot claim a delivery_id or attribute itself as a delivery.
    let input_provider = FakeProvider::new(FakeMode::Input).with_capabilities(AgentCapabilities {
        rich_input: Vec::new(),
        dynamic_input: true,
        user_actions: vec![],
        durable_continuation: true,
        context_compaction: true,
        native_sessions: false,
    });
    let (_dir2, input_harness) = harness_fixture(input_provider.clone()).await;
    let input_store = input_harness.inner.execution_store.clone();
    let steer_turn = AgentTurnRef::new("session-1", "turn-steer-check");
    let (_p_steer, steer_settle) = start_live(
        &input_harness,
        &input_provider,
        run_params(steer_turn.clone(), "initial-msg"),
    )
    .await;
    let reserved_for_steer = input_store
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: "user-1".into(),
                    client_request_id: "steer-claim-1".into(),
                },
                target_session_id: "session-1".into(),
                input: WorkerDeliveryInput::Text {
                    text: "late steer".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();
    let claim_attempt = input_harness
        .submit_input(input_params(&steer_turn, &reserved_for_steer.delivery_id))
        .await
        .unwrap();
    assert_eq!(
        claim_attempt
            .permit
            .consume()
            .await
            .err()
            .unwrap()
            .error_code(),
        talos_error::ErrorCode::InvalidRequest
    );
    assert!(!input_provider.input_received.load(Ordering::Acquire));
    assert!(matches!(
        steer_settle.recv().await.unwrap(),
        AgentRunSettlement::Finished { result: Err(_), .. }
    ));

    // Normal steer on a fresh Turn succeeds and never carries delivery_input.
    input_provider.started.store(false, Ordering::Release);
    let steer_turn_2 = AgentTurnRef::new("session-1", "turn-steer-check-2");
    let (_p_steer2, steer_settle_2) = start_live(
        &input_harness,
        &input_provider,
        run_params(steer_turn_2.clone(), "initial-msg-2"),
    )
    .await;
    deliver_input(
        &input_harness,
        &input_provider,
        input_params(&steer_turn_2, "ordinary-steer-msg"),
    )
    .await;
    assert!(matches!(
        steer_settle_2.recv().await.unwrap(),
        AgentRunSettlement::Finished { result: Ok(()), .. }
    ));
    let steer_page = input_store
        .read_events(AgentSessionEventsParams {
            session: run_params(steer_turn_2, "initial-msg-2").context.session,
            after_cursor: None,
            limit: MAX_EXECUTION_PAGE_EVENTS,
        })
        .await
        .unwrap();
    assert!(steer_page
        .events
        .iter()
        .all(|fact| fact.delivery_input.is_none()));
}
