use super::*;
use talos_agent_api::{AgentToolCall, AgentToolCallArguments};

async fn proposal(store: &WorkerExecutionStore) -> WorkerDeliveryReservationRequest {
    let source = seed_primary(store, "caller", "agent-a", "live", false).await;
    seed_primary(store, "target", "agent-b", "seed", true).await;
    let message = make_message("live", "invocation-message", AgentMessageRole::Agent, vec![AgentMessageBlockContent::ToolCall(AgentToolCall {
        call_id: "send-call".into(), name: "session".into(), progress: vec![],
        arguments: AgentToolCallArguments::Complete { value: serde_json::json!({"action":"send", "sessionId":"target", "input":{"type":"text","text":"exact"}}).into() },
    })]);
    let mut completed = event(2, AgentEventPayload::MessageCompleted(message.clone()));
    completed.identity = AgentTurnRef::new("caller", "live");
    let mut cp = checkpoint(2);
    cp.messages = vec![message];
    store
        .append(&source, vec![completed], &cp, None)
        .await
        .unwrap();
    tool_text_req(
        "alice",
        caller("caller", "live", "agent-a"),
        "send-call",
        WorkerDeliveryCausalOrigin::FreshTurn,
        "target",
        "exact",
    )
}

#[tokio::test]
async fn capacity_failure_rolls_back_approval_consumption_and_changed_payload_is_refused() {
    let (_dir, store) = open_store().await;
    let request = proposal(&store).await;
    let token = store
        .prepare_session_send_confirmation(&request)
        .await
        .unwrap();
    assert_eq!(
        store
            .prepare_session_send_confirmation(&request)
            .await
            .unwrap(),
        token
    );
    approve(&store, &request, 3).await;
    let limits = WorkerDeliveryLimits {
        max_pending_per_target: NonZeroU32::new(1).unwrap(),
        ..Default::default()
    };
    let filler = store
        .reserve_delivery(&client_text_req("alice", "fill", "target", "busy"), limits)
        .await
        .unwrap();
    assert!(store
        .reserve_confirmed_tool_delivery(&request, limits, Some(&token))
        .await
        .unwrap_err()
        .is_code(ErrorCode::MessageQueueFull));
    let consumed: Option<String> = sqlx::query_scalar(
        "SELECT consumed_delivery_id FROM session_tool_approvals WHERE token = ?",
    )
    .bind(&token)
    .fetch_one(&store.pool)
    .await
    .unwrap();
    assert_eq!(consumed, None);
    let mut changed = request.clone();
    changed.input = WorkerDeliveryInput::Text {
        text: "changed".into(),
    };
    assert!(store
        .reserve_confirmed_tool_delivery(&changed, WorkerDeliveryLimits::default(), Some(&token))
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    reject_delivery_fixture(&store, &filler.delivery_id, "test withdrawal").await;
    let accepted = store
        .reserve_confirmed_tool_delivery(&request, limits, Some(&token))
        .await
        .unwrap();
    assert_eq!(
        store
            .reserve_confirmed_tool_delivery(&request, limits, Some(&token))
            .await
            .unwrap(),
        accepted
    );
    let consumed: Option<String> = sqlx::query_scalar(
        "SELECT consumed_delivery_id FROM session_tool_approvals WHERE token = ?",
    )
    .bind(&token)
    .fetch_one(&store.pool)
    .await
    .unwrap();
    assert_eq!(consumed.as_ref(), Some(&accepted.delivery_id));
    reject_delivery_fixture(&store, &accepted.delivery_id, "withdrawn").await;
    assert!(store
        .reserve_confirmed_tool_delivery(&request, limits, Some(&token))
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
}

#[tokio::test]
async fn confirmation_cannot_survive_target_clear_or_authorize_self_send() {
    let (_dir, store) = open_store().await;
    let request = proposal(&store).await;
    let token = store
        .prepare_session_send_confirmation(&request)
        .await
        .unwrap();
    approve(&store, &request, 3).await;
    let mut self_send = request.clone();
    self_send.target_session_id = "caller".into();
    assert!(store
        .reserve_confirmed_tool_delivery(&self_send, WorkerDeliveryLimits::default(), Some(&token))
        .await
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
    let target = session_ctx("target", "alice", "ws-1", "agent-b");
    store.clear(&target, 0).await.unwrap();
    assert!(store
        .reserve_confirmed_tool_delivery(&request, WorkerDeliveryLimits::default(), Some(&token))
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM session_deliveries")
        .fetch_one(&store.pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
}

#[tokio::test]
async fn only_fresh_exact_confirmation_can_restart_a_repeated_target_budget() {
    let (_dir, store) = open_store().await;
    let first_request = proposal(&store).await;
    let limits = WorkerDeliveryLimits::default();
    let first = store
        .reserve_confirmed_tool_delivery(&first_request, limits, None)
        .await
        .unwrap();
    let source = session_ctx("caller", "alice", "ws-1", "agent-a");
    let message = make_message("live", "second-invocation", AgentMessageRole::Agent, vec![AgentMessageBlockContent::ToolCall(AgentToolCall {
        call_id: "second-call".into(), name: "session".into(), progress: vec![],
        arguments: AgentToolCallArguments::Complete { value: serde_json::json!({"action":"send","sessionId":"target","input":{"type":"text","text":"exact"}}).into() },
    })]);
    let mut completed = event(3, AgentEventPayload::MessageCompleted(message.clone()));
    completed.identity = AgentTurnRef::new("caller", "live");
    let mut cp = checkpoint(3);
    cp.messages = vec![message];
    store
        .append(&source, vec![completed], &cp, None)
        .await
        .unwrap();
    let second_request = tool_text_req(
        "alice",
        caller("caller", "live", "agent-a"),
        "second-call",
        WorkerDeliveryCausalOrigin::FreshTurn,
        "target",
        "exact",
    );
    assert!(store
        .reserve_confirmed_tool_delivery(&second_request, limits, None)
        .await
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
    let token = store
        .prepare_session_send_confirmation(&second_request)
        .await
        .unwrap();
    approve(&store, &second_request, 4).await;
    let second = store
        .reserve_confirmed_tool_delivery(&second_request, limits, Some(&token))
        .await
        .unwrap();
    assert_ne!(first.delivery_id, second.delivery_id);
    assert_ne!(first.chain_root_delivery_id, second.chain_root_delivery_id);
}

async fn approve(
    store: &WorkerExecutionStore,
    request: &WorkerDeliveryReservationRequest,
    sequence: u64,
) {
    use talos_types::{
        PendingUserAction, SandboxApprovalDecision, SandboxApprovalParams,
        SandboxApprovalPresentation, SandboxApprovalReason, SessionSendInput, UserActionParams,
        UserActionResponse, UserActionState,
    };
    let WorkerDeliveryRequester::Tool {
        caller, call_id, ..
    } = &request.requester
    else {
        unreachable!()
    };
    let action_id = format!("approve-{call_id}");
    let source = session_ctx(&caller.session_id, "alice", "ws-1", &caller.agent_id);
    let mut waiting = event(
        sequence,
        AgentEventPayload::WaitingForInput(talos_agent_api::AgentPendingInput::UserAction {
            action: PendingUserAction {
                action_id: action_id.clone(),
                call_id: call_id.clone(),
                item_id: None,
                state: UserActionState::Pending,
                params: UserActionParams::SandboxApproval(SandboxApprovalParams {
                    tool_name: "session".into(),
                    reason: SandboxApprovalReason::SessionCommunication,
                    presentation: SandboxApprovalPresentation::SessionSend {
                        session_id: request.target_session_id.clone(),
                        input: match &request.input {
                            WorkerDeliveryInput::Text { text } => {
                                SessionSendInput::Text { text: text.clone() }
                            }
                            WorkerDeliveryInput::Forward {
                                source_turn,
                                message_id,
                            } => SessionSendInput::Forward {
                                turn: source_turn.clone(),
                                message_id: message_id.clone(),
                            },
                        },
                    },
                    available_decisions: vec![SandboxApprovalDecision::AllowOnce],
                }),
            },
        }),
    );
    waiting.identity = AgentTurnRef::new(&caller.session_id, &caller.turn_id);
    store
        .record_waiting_continuation(
            &source,
            &waiting.identity,
            sequence,
            &talos_agent_api::AgentContinuationRef {
                opaque_id: format!("continuation-{call_id}"),
            },
        )
        .await
        .unwrap();
    store
        .append(
            &source,
            vec![waiting],
            &checkpoint(sequence),
            Some(agent_protocol::AgentExecutionSettlement::WaitingForInput {
                metrics: AgentRunMetrics::default(),
            }),
        )
        .await
        .unwrap();
    let command: String = sqlx::query_scalar("SELECT request_json FROM turn_admissions WHERE session_id = ? ORDER BY first_offset LIMIT 1").bind(&caller.session_id).fetch_one(&store.pool).await.unwrap();
    let agent_protocol::AgentExecutionCommand::Run { mut params } =
        serde_json::from_str(&command).unwrap()
    else {
        unreachable!()
    };
    params.context.turn_id = caller.turn_id.clone();
    params.intent = agent_protocol::AgentRunIntent::RespondUserAction;
    params.input = make_message(
        &caller.turn_id,
        &format!("response-{call_id}"),
        AgentMessageRole::User,
        vec![AgentMessageBlockContent::UserContent(
            talos_types::AgentUserContent::UserActionResponse {
                action_id,
                response: UserActionResponse::SandboxApproval(SandboxApprovalDecision::AllowOnce),
            },
        )],
    );
    let mut completed = event(
        sequence + 1,
        AgentEventPayload::MessageCompleted(params.input.clone()),
    );
    completed.identity = AgentTurnRef::new(&caller.session_id, &caller.turn_id);
    store
        .admit(
            &source,
            &agent_protocol::AgentExecutionCommand::Run { params },
            vec![completed],
            &checkpoint(sequence + 1),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn automatic_return_cycle_requires_fresh_exact_approval_from_the_receiving_agent() {
    let (_dir, store) = open_store().await;
    let request = proposal(&store).await;
    let limits = WorkerDeliveryLimits::default();
    let first = store
        .reserve_confirmed_tool_delivery(&request, limits, None)
        .await
        .unwrap();
    let admitted = super::forward_tests::admit_forward(&store, &first.delivery_id).await;
    let b = session_ctx("target", "alice", "ws-1", "agent-b");
    let message = make_message(&admitted.turn_id, "return-invocation", AgentMessageRole::Agent, vec![AgentMessageBlockContent::ToolCall(AgentToolCall {
        call_id: "return-call".into(), name: "session".into(), progress: vec![],
        arguments: AgentToolCallArguments::Complete { value: serde_json::json!({"action":"send","sessionId":"caller","input":{"type":"text","text":"exact"}}).into() },
    })]);
    let mut completed = event(3, AgentEventPayload::MessageCompleted(message.clone()));
    completed.identity = AgentTurnRef::new("target", &admitted.turn_id);
    let mut cp = checkpoint(3);
    cp.messages = vec![message];
    store.append(&b, vec![completed], &cp, None).await.unwrap();
    let returning = tool_text_req(
        "alice",
        caller("target", &admitted.turn_id, "agent-b"),
        "return-call",
        WorkerDeliveryCausalOrigin::FollowUp {
            parent_delivery_id: first.delivery_id,
        },
        "caller",
        "exact",
    );
    assert!(store
        .reserve_confirmed_tool_delivery(&returning, limits, None)
        .await
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
    let token = store
        .prepare_session_send_confirmation(&returning)
        .await
        .unwrap();
    approve(&store, &returning, 4).await;
    let mut wrong_call = returning.clone();
    let WorkerDeliveryRequester::Tool { call_id, .. } = &mut wrong_call.requester else {
        unreachable!()
    };
    *call_id = "another-call".into();
    assert!(store
        .reserve_confirmed_tool_delivery(&wrong_call, limits, Some(&token))
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    let second = store
        .reserve_confirmed_tool_delivery(&returning, limits, Some(&token))
        .await
        .unwrap();
    assert_ne!(second.chain_root_delivery_id, first.chain_root_delivery_id);
    assert_eq!(
        second.author,
        WorkerDeliveryAuthor::Agent {
            agent_id: "agent-b".into()
        }
    );
}

#[tokio::test]
async fn two_exact_approved_forwards_preserve_author_and_tokens_cannot_cross_replay_keys() {
    use talos_agent_api::{AgentAssistantText, AgentAssistantTextPhase};
    let (_dir, store) = open_store().await;
    let origin = seed_primary(&store, "origin", "original-agent", "original-turn", false).await;
    finish_turn(
        &store,
        &origin,
        "original-turn",
        2,
        vec![make_message(
            "original-turn",
            "immutable-original",
            AgentMessageRole::Agent,
            vec![AgentMessageBlockContent::AssistantText(
                AgentAssistantText {
                    phase: AgentAssistantTextPhase::FinalAnswer,
                    text: "Immutable original answer".into(),
                },
            )],
        )],
    )
    .await;
    seed_primary(&store, "caller", "agent-a", "live", false).await;
    let target = seed_primary(&store, "target", "agent-b", "seed", true).await;
    let request = |call_id: &str| {
        forward_req(
            WorkerDeliveryRequester::Tool {
                user_id: "alice".into(),
                caller: caller("caller", "live", "agent-a"),
                call_id: call_id.into(),
                causal_origin: WorkerDeliveryCausalOrigin::FreshTurn,
            },
            "target",
            "origin",
            "original-turn",
            "immutable-original",
        )
    };
    let first_request = request("forward-1");
    let second_request = request("forward-2");
    let first_token = store
        .prepare_session_send_confirmation(&first_request)
        .await
        .unwrap();
    let second_token = store
        .prepare_session_send_confirmation(&second_request)
        .await
        .unwrap();
    approve(&store, &first_request, 2).await;
    let first = store
        .reserve_confirmed_tool_delivery(
            &first_request,
            WorkerDeliveryLimits::default(),
            Some(&first_token),
        )
        .await
        .unwrap();
    approve(&store, &second_request, 4).await;
    assert!(store
        .reserve_confirmed_tool_delivery(
            &first_request,
            WorkerDeliveryLimits::default(),
            Some(&second_token)
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    let second = store
        .reserve_confirmed_tool_delivery(
            &second_request,
            WorkerDeliveryLimits::default(),
            Some(&second_token),
        )
        .await
        .unwrap();
    assert_eq!(first.message_id, second.message_id);
    assert_eq!(first.author, second.author);
    assert_eq!(
        first.author,
        WorkerDeliveryAuthor::Agent {
            agent_id: "original-agent".into()
        }
    );
    assert_ne!(first.delivery_id, second.delivery_id);
    let admitted_first = super::forward_tests::admit_forward(&store, &first.delivery_id).await;
    finish_turn(&store, &target, &admitted_first.turn_id, 3, vec![]).await;
    let admitted_second = super::forward_tests::admit_forward(&store, &second.delivery_id).await;
    if let Some(output) = std::env::var_os("TALOS_DELIVERY_TRACE_DIR") {
        let trace = serde_json::json!({"scenario":"two independently committed exact approvals forward one immutable message",
            "messageId":first.message_id,"author":first.author,"approvals":[{"callId":"forward-1","decision":"allowOnce"},{"callId":"forward-2","decision":"allowOnce"}],
            "deliveries":[{"deliveryId":first.delivery_id,"turn":{"sessionId":"target","turnId":admitted_first.turn_id}},
                {"deliveryId":second.delivery_id,"turn":{"sessionId":"target","turnId":admitted_second.turn_id}}]});
        std::fs::create_dir_all(&output).unwrap();
        std::fs::write(
            std::path::Path::new(&output).join("exact-approved-forwards.json"),
            serde_json::to_vec_pretty(&trace).unwrap(),
        )
        .unwrap();
    }
}
