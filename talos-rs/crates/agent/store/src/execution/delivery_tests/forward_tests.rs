use talos_agent_api::{
    AgentAssistantText, AgentAssistantTextPhase, AgentMessageBlockContent, AgentMessageRole,
    AgentReasoning, AgentToolCall, AgentToolCallArguments, AgentToolResult, AgentTurnRef,
};
use talos_types::{AgentUserContent, SessionTreeIdentity};

use super::*;

#[tokio::test]
async fn distinct_forwards_preserve_original_author_and_message_id_without_private_content() {
    let (_dir, store) = open_store().await;

    let source_ctx = session_ctx("source", "alice", "ws-1", "agent-source");
    let caller_ctx = session_ctx("caller", "alice", "ws-2", "agent-caller");
    let target_ctx = session_ctx("target", "alice", "ws-3", "agent-target");

    seed_run(
        &store,
        &source_ctx,
        "t-src",
        SessionTreeIdentity::Primary,
        false,
    )
    .await;
    seed_run(
        &store,
        &caller_ctx,
        "t-call",
        SessionTreeIdentity::Primary,
        false,
    )
    .await;
    seed_run(
        &store,
        &target_ctx,
        "t-tgt",
        SessionTreeIdentity::Primary,
        true,
    )
    .await;

    let user_msg = make_message(
        "t-src",
        "msg-user-1",
        AgentMessageRole::User,
        vec![AgentMessageBlockContent::UserContent(
            AgentUserContent::Text {
                text: "user prompt".into(),
            },
        )],
    );
    let agent_msg = make_message(
        "t-src",
        "msg-agent-1",
        AgentMessageRole::Agent,
        vec![
            AgentMessageBlockContent::Reasoning(AgentReasoning {
                text: "SECRET_REASONING".into(),
            }),
            AgentMessageBlockContent::AssistantText(AgentAssistantText {
                phase: AgentAssistantTextPhase::Pending,
                text: "SECRET_PENDING".into(),
            }),
            AgentMessageBlockContent::ToolCall(AgentToolCall {
                call_id: "tc-1".into(),
                name: "bash".into(),
                arguments: AgentToolCallArguments::Complete {
                    value: serde_json::json!({"cmd": "SECRET_CMD"}).into(),
                },
                progress: vec![],
            }),
            AgentMessageBlockContent::AssistantText(AgentAssistantText {
                phase: AgentAssistantTextPhase::Commentary,
                text: "Visible note. ".into(),
            }),
            AgentMessageBlockContent::AssistantText(AgentAssistantText {
                phase: AgentAssistantTextPhase::FinalAnswer,
                text: "Final answer.".into(),
            }),
        ],
    );
    let tool_msg = make_message(
        "t-src",
        "msg-tool-1",
        AgentMessageRole::Tool,
        vec![AgentMessageBlockContent::ToolResult(AgentToolResult {
            metrics: None,
            call_id: "tc-1".into(),
            tool_name: "bash".into(),
            content: vec![],
            is_error: false,
        })],
    );
    let reasoning_only_msg = make_message(
        "t-src",
        "msg-reasoning-only",
        AgentMessageRole::Agent,
        vec![AgentMessageBlockContent::Reasoning(AgentReasoning {
            text: "PRIVATE_ONLY".into(),
        })],
    );
    let pending_only_msg = make_message(
        "t-src",
        "msg-pending-only",
        AgentMessageRole::Agent,
        vec![AgentMessageBlockContent::AssistantText(
            AgentAssistantText {
                phase: AgentAssistantTextPhase::Pending,
                text: "UNPUBLISHED".into(),
            },
        )],
    );

    finish_turn(
        &store,
        &source_ctx,
        "t-src",
        2,
        vec![
            user_msg,
            agent_msg,
            tool_msg,
            reasoning_only_msg,
            pending_only_msg,
        ],
    )
    .await;

    let limits = WorkerDeliveryLimits::default();
    let client_fwd = store
        .reserve_delivery(
            &forward_req(
                WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "fwd-client-1".into(),
                },
                "target",
                "source",
                "t-src",
                "msg-agent-1",
            ),
            limits,
        )
        .await
        .unwrap();

    let tool_fwd = store
        .reserve_delivery(
            &forward_req(
                WorkerDeliveryRequester::Tool {
                    user_id: "alice".into(),
                    caller: caller("caller", "t-call", "agent-caller"),
                    call_id: "fwd-tool-1".into(),
                    causal_origin: WorkerDeliveryCausalOrigin::FreshTurn,
                },
                "target",
                "source",
                "t-src",
                "msg-agent-1",
            ),
            limits,
        )
        .await
        .unwrap();

    assert_ne!(client_fwd.delivery_id, tool_fwd.delivery_id);
    assert_eq!(client_fwd.message_id, "msg-agent-1");
    assert_eq!(tool_fwd.message_id, "msg-agent-1");
    assert_eq!(
        client_fwd.author,
        WorkerDeliveryAuthor::Agent {
            agent_id: "agent-source".into()
        }
    );
    assert_eq!(tool_fwd.author, client_fwd.author);

    let rec = store
        .delivery_record(&tool_fwd.delivery_id, "alice")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(rec.text, "Visible note. Final answer.");
    assert!(!rec.text.contains("SECRET_"));
    assert_eq!(
        rec.forward_source_turn,
        Some(AgentTurnRef::new("source", "t-src"))
    );

    let user_fwd = store
        .reserve_delivery(
            &forward_req(
                WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "fwd-user".into(),
                },
                "target",
                "source",
                "t-src",
                "msg-user-1",
            ),
            limits,
        )
        .await
        .unwrap();
    assert_eq!(
        user_fwd.author,
        WorkerDeliveryAuthor::User {
            user_id: "alice".into()
        }
    );
    assert_eq!(user_fwd.message_id, "msg-user-1");

    for (msg_id, expected_code) in [
        ("msg-tool-1", ErrorCode::PermissionDenied),
        ("msg-reasoning-only", ErrorCode::PermissionDenied),
        ("msg-pending-only", ErrorCode::PermissionDenied),
        ("msg-missing", ErrorCode::ResourceNotFound),
    ] {
        let err = store
            .reserve_delivery(
                &forward_req(
                    WorkerDeliveryRequester::Client {
                        user_id: "alice".into(),
                        client_request_id: format!("deny-{msg_id}"),
                    },
                    "target",
                    "source",
                    "t-src",
                    msg_id,
                ),
                limits,
            )
            .await
            .unwrap_err();
        assert!(err.is_code(expected_code), "{msg_id}: {err:?}");
    }

    let active_err = store
        .reserve_delivery(
            &forward_req(
                WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "deny-active".into(),
                },
                "target",
                "caller",
                "t-call",
                "seed-input-t-call",
            ),
            limits,
        )
        .await
        .unwrap_err();
    assert!(active_err.is_code(ErrorCode::ResourceNotFound));
}

async fn prepare_forward(
    store: &WorkerExecutionStore,
    delivery_id: &str,
) -> WorkerDeliveryPreparationOutcome {
    let info = store
        .delivery_target_info(delivery_id, "alice")
        .await
        .unwrap();
    let context = store
        .latest_session_prepared_context(&info.target_session_id, info.target_generation)
        .await
        .unwrap()
        .unwrap();
    store
        .prepare_delivery_admission(delivery_id, "alice", true, false, Ok(context))
        .await
        .unwrap()
}

pub(super) async fn admit_forward(
    store: &WorkerExecutionStore,
    delivery_id: &str,
) -> WorkerDeliveryPreparedSubmission {
    let WorkerDeliveryPreparationOutcome::Ready(prepared) =
        prepare_forward(store, delivery_id).await
    else {
        panic!("expected ready forward");
    };
    let command = agent_protocol::AgentExecutionCommand::Run {
        params: Box::new(prepared.canonical_run_params()),
    };
    let mut started = event(1, AgentEventPayload::TurnStarted(AgentTurnStarted {}));
    started.identity = AgentTurnRef::new(&prepared.target_binding.session_id, &prepared.turn_id);
    let mut input = event(
        2,
        AgentEventPayload::MessageCompleted(prepared.canonical_input_message()),
    );
    input.identity = started.identity.clone();
    store
        .admit(
            &prepared.target_binding,
            &command,
            vec![started, input],
            &checkpoint(2),
        )
        .await
        .unwrap();
    *prepared
}

#[tokio::test]
async fn repeated_forward_preserves_original_identity_through_real_admission_and_clear() {
    let (_dir, store) = open_store().await;
    let a = seed_primary(&store, "a", "agent-a", "a-turn", false).await;
    let b = seed_primary(&store, "b", "agent-b", "b-seed", true).await;
    seed_primary(&store, "c", "agent-c", "c-seed", true).await;
    seed_primary(&store, "ordinary", "agent-ordinary", "ordinary-seed", true).await;
    seed_primary(&store, "cleared", "agent-cleared", "cleared-seed", true).await;
    finish_turn(
        &store,
        &a,
        "a-turn",
        2,
        vec![make_message(
            "a-turn",
            "original",
            AgentMessageRole::Agent,
            vec![AgentMessageBlockContent::AssistantText(
                AgentAssistantText {
                    phase: AgentAssistantTextPhase::FinalAnswer,
                    text: "Original answer".into(),
                },
            )],
        )],
    )
    .await;
    let requester = |key: &str| WorkerDeliveryRequester::Client {
        user_id: "alice".into(),
        client_request_id: key.into(),
    };
    let limits = WorkerDeliveryLimits::default();
    let first = store
        .reserve_delivery(
            &forward_req(requester("a-to-b"), "b", "a", "a-turn", "original"),
            limits,
        )
        .await
        .unwrap();
    let admitted_b = admit_forward(&store, &first.delivery_id).await;
    let delivered_input = admitted_b.canonical_input_message();
    assert_eq!(delivered_input.role, AgentMessageRole::User);
    assert_eq!(delivered_input.message_id, first.delivery_id);
    finish_turn(
        &store,
        &b,
        &admitted_b.turn_id,
        3,
        vec![
            make_message(
                &admitted_b.turn_id,
                "b-answer",
                AgentMessageRole::Agent,
                vec![AgentMessageBlockContent::AssistantText(
                    AgentAssistantText {
                        phase: AgentAssistantTextPhase::FinalAnswer,
                        text: "B's own answer".into(),
                    },
                )],
            ),
            make_message(
                &admitted_b.turn_id,
                "ordinary-user",
                AgentMessageRole::User,
                vec![AgentMessageBlockContent::UserContent(
                    AgentUserContent::Text {
                        text: "Ordinary user message".into(),
                    },
                )],
            ),
        ],
    )
    .await;

    // The public reference must name the actual message in B, never the original ID.
    let guessed = store
        .reserve_delivery(
            &forward_req(
                requester("guessed-original"),
                "c",
                "b",
                &admitted_b.turn_id,
                "original",
            ),
            limits,
        )
        .await
        .unwrap_err();
    assert!(guessed.is_code(ErrorCode::ResourceNotFound));
    let request = forward_req(
        requester("b-to-c"),
        "c",
        "b",
        &admitted_b.turn_id,
        &first.delivery_id,
    );
    let second = store.reserve_delivery(&request, limits).await.unwrap();
    assert_eq!(second.message_id, first.message_id);
    assert_eq!(second.author, first.author);
    assert_eq!(
        second.author,
        WorkerDeliveryAuthor::Agent {
            agent_id: "agent-a".into()
        }
    );
    assert_ne!(second.delivery_id, first.delivery_id);
    assert_eq!(
        store.reserve_delivery(&request, limits).await.unwrap(),
        second
    );
    let admitted_c = admit_forward(&store, &second.delivery_id).await;
    assert_eq!(admitted_c.message_text, "Original answer");
    if let Some(output) = std::env::var_os("TALOS_DELIVERY_TRACE_DIR") {
        let trace = serde_json::json!({
            "scenario": "one immutable message, two deliveries, one committed Turn per delivery",
            "messageId": first.message_id, "author": first.author,
            "deliveries": [
                {"deliveryId":first.delivery_id,"turn":{"sessionId":"b","turnId":admitted_b.turn_id},"inputId":admitted_b.input_id},
                {"deliveryId":second.delivery_id,"turn":{"sessionId":"c","turnId":admitted_c.turn_id},"inputId":admitted_c.input_id}
            ]
        });
        std::fs::create_dir_all(&output).unwrap();
        std::fs::write(
            std::path::Path::new(&output).join("immutable-message-two-deliveries.json"),
            serde_json::to_vec_pretty(&trace).unwrap(),
        )
        .unwrap();
    }

    assert_eq!(
        store
            .delivery_receipt(&second.delivery_id, "alice")
            .await
            .unwrap()
            .unwrap()
            .status,
        WorkerDeliveryReceiptStatus::Admitted {
            turn: AgentTurnRef::new("c", &admitted_c.turn_id),
        },
    );

    for (message_id, expected_author) in [
        (
            "b-answer",
            WorkerDeliveryAuthor::Agent {
                agent_id: "agent-b".into(),
            },
        ),
        (
            "ordinary-user",
            WorkerDeliveryAuthor::User {
                user_id: "alice".into(),
            },
        ),
    ] {
        let ordinary = store
            .reserve_delivery(
                &forward_req(
                    requester(message_id),
                    "ordinary",
                    "b",
                    &admitted_b.turn_id,
                    message_id,
                ),
                limits,
            )
            .await
            .unwrap();
        assert_eq!(ordinary.message_id, message_id);
        assert_eq!(ordinary.author, expected_author);
        let admitted = admit_forward(&store, &ordinary.delivery_id).await;
        finish_turn(
            &store,
            &admitted.target_binding,
            &admitted.turn_id,
            3,
            vec![],
        )
        .await;
    }

    let stale = store
        .reserve_delivery(
            &forward_req(
                requester("clear-before-admission"),
                "cleared",
                "b",
                &admitted_b.turn_id,
                &first.delivery_id,
            ),
            limits,
        )
        .await
        .unwrap();
    // A receipt for another Turn cannot relabel this input, and cannot block
    // ordinary messages from the same Turn.
    sqlx::query(
        "UPDATE session_deliveries SET admitted_turn_id = 'another-turn' WHERE delivery_id = ?",
    )
    .bind(&first.delivery_id)
    .execute(&store.pool)
    .await
    .unwrap();
    let mismatch = store
        .reserve_delivery(
            &forward_req(
                requester("mismatched-receipt"),
                "ordinary",
                "b",
                &admitted_b.turn_id,
                &first.delivery_id,
            ),
            limits,
        )
        .await
        .unwrap_err();
    assert!(mismatch.is_code(ErrorCode::PermissionDenied));
    let ordinary = store
        .reserve_delivery(
            &forward_req(
                requester("ordinary-with-invalid-receipt"),
                "ordinary",
                "b",
                &admitted_b.turn_id,
                "b-answer",
            ),
            limits,
        )
        .await
        .unwrap();
    assert_eq!(
        ordinary.author,
        WorkerDeliveryAuthor::Agent {
            agent_id: "agent-b".into()
        }
    );
    admit_forward(&store, &ordinary.delivery_id).await;
    store.clear(&b, 0).await.unwrap();
    assert!(matches!(
        prepare_forward(&store, &stale.delivery_id).await,
        WorkerDeliveryPreparationOutcome::Settled(WorkerDeliveryReceipt {
            status: WorkerDeliveryReceiptStatus::Rejected { .. },
            ..
        })
    ));
}

#[tokio::test]
async fn repeated_forward_checks_original_history_and_verifies_direct_fork_admission() {
    let (_dir, store) = open_store().await;
    let a = seed_primary(&store, "a", "agent-a", "a-turn", false).await;
    let b = seed_primary(&store, "b", "agent-b", "b-seed", true).await;
    seed_primary(&store, "c", "agent-c", "c-seed", true).await;
    seed_primary(&store, "pending", "agent-pending", "pending-seed", true).await;
    finish_turn(
        &store,
        &a,
        "a-turn",
        2,
        vec![make_message(
            "a-turn",
            "original",
            AgentMessageRole::Agent,
            vec![AgentMessageBlockContent::AssistantText(
                AgentAssistantText {
                    phase: AgentAssistantTextPhase::FinalAnswer,
                    text: "Original answer".into(),
                },
            )],
        )],
    )
    .await;
    let requester = |key: &str| WorkerDeliveryRequester::Client {
        user_id: "alice".into(),
        client_request_id: key.into(),
    };
    let limits = WorkerDeliveryLimits::default();
    let first = store
        .reserve_delivery(
            &forward_req(requester("first"), "b", "a", "a-turn", "original"),
            limits,
        )
        .await
        .unwrap();
    let admitted_b = admit_forward(&store, &first.delivery_id).await;
    finish_turn(&store, &b, &admitted_b.turn_id, 3, vec![]).await;
    let mut fork = b.clone();
    fork.session_id = "fork-b".into();
    store
        .fork_session_history(&b, &fork, &admitted_b.turn_id, async { Ok(()) })
        .await
        .unwrap();
    let second = store
        .reserve_delivery(
            &forward_req(
                requester("from-fork"),
                "c",
                "fork-b",
                &admitted_b.turn_id,
                &first.delivery_id,
            ),
            limits,
        )
        .await
        .unwrap();
    assert_eq!(second.message_id, first.message_id);
    assert_eq!(second.author, first.author);
    admit_forward(&store, &second.delivery_id).await;
    let attribution = store
        .delivery_attribution(&second.delivery_id, "alice")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        attribution.forward_source_turn,
        Some(AgentTurnRef::new("fork-b", &admitted_b.turn_id))
    );
    assert_eq!(
        attribution.author_source_turn,
        Some(AgentTurnRef::new("a", "a-turn"))
    );
    assert_eq!(attribution.author_source_generation, Some(0));

    let stale_request = forward_req(
        requester("pending-original-clear"),
        "pending",
        "b",
        &admitted_b.turn_id,
        &first.delivery_id,
    );
    let stale = store
        .reserve_delivery(&stale_request, limits)
        .await
        .unwrap();
    store.clear(&a, 0).await.unwrap();
    let replay_error = store
        .reserve_delivery(&stale_request, limits)
        .await
        .unwrap_err();
    assert!(replay_error.is_code(ErrorCode::Conflict));
    let replay_error = store.replay_delivery(&stale_request).await.unwrap_err();
    assert!(replay_error.is_code(ErrorCode::Conflict));
    for source in ["b", "fork-b"] {
        let error = store
            .reserve_delivery(
                &forward_req(
                    requester(source),
                    "pending",
                    source,
                    &admitted_b.turn_id,
                    &first.delivery_id,
                ),
                limits,
            )
            .await
            .unwrap_err();
        assert!(error.is_code(ErrorCode::EventCursorExpired));
    }
    let settled_request = forward_req(
        requester("from-fork"),
        "c",
        "fork-b",
        &admitted_b.turn_id,
        &first.delivery_id,
    );
    // A cleared generation preserves settled evidence while scope remains authorized.
    let settled = store
        .reserve_delivery(&settled_request, limits)
        .await
        .unwrap();
    assert_eq!(settled.delivery_id, second.delivery_id);
    assert!(matches!(
        settled.status,
        WorkerDeliveryReceiptStatus::Admitted { .. }
    ));
    store.retire(&a).await.unwrap();
    for request in [&stale_request, &settled_request] {
        let replay_error = store.reserve_delivery(request, limits).await.unwrap_err();
        assert!(replay_error.is_code(ErrorCode::PermissionDenied));
        let replay_error = store.replay_delivery(request).await.unwrap_err();
        assert!(replay_error.is_code(ErrorCode::PermissionDenied));
    }
    assert!(matches!(
        prepare_forward(&store, &stale.delivery_id).await,
        WorkerDeliveryPreparationOutcome::Settled(WorkerDeliveryReceipt {
            status: WorkerDeliveryReceiptStatus::Rejected { .. },
            ..
        })
    ));
    // The projection receives the original generation even after clear, so it can
    // redact immutable authorship while preserving the independent trigger.
    let after_clear = store
        .delivery_attribution(&second.delivery_id, "alice")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after_clear, attribution);
}

#[tokio::test]
async fn repeated_forward_of_direct_text_keeps_first_readable_history_source() {
    let (_dir, store) = open_store().await;
    let b = seed_primary(&store, "b", "agent-b", "b-seed", true).await;
    let c = seed_primary(&store, "c", "agent-c", "c-seed", true).await;
    seed_primary(&store, "d", "agent-d", "d-seed", true).await;
    let limits = WorkerDeliveryLimits::default();
    let first = store
        .reserve_delivery(&client_text_req("alice", "text", "b", "Hello"), limits)
        .await
        .unwrap();
    let admitted_b = admit_forward(&store, &first.delivery_id).await;
    finish_turn(&store, &b, &admitted_b.turn_id, 3, vec![]).await;
    let second = store
        .reserve_delivery(
            &forward_req(
                WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "second".into(),
                },
                "c",
                "b",
                &admitted_b.turn_id,
                &first.delivery_id,
            ),
            limits,
        )
        .await
        .unwrap();
    let admitted_c = admit_forward(&store, &second.delivery_id).await;
    finish_turn(&store, &c, &admitted_c.turn_id, 3, vec![]).await;
    let third = store
        .reserve_delivery(
            &forward_req(
                WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "third".into(),
                },
                "d",
                "c",
                &admitted_c.turn_id,
                &second.delivery_id,
            ),
            limits,
        )
        .await
        .unwrap();
    assert_eq!(third.message_id, first.message_id);
    assert_eq!(third.author, first.author);
    admit_forward(&store, &third.delivery_id).await;
    let attribution = store
        .delivery_attribution(&third.delivery_id, "alice")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        attribution.author_source_turn,
        Some(AgentTurnRef::new("b", &admitted_b.turn_id))
    );
    assert_eq!(attribution.author_source_generation, Some(0));
}
