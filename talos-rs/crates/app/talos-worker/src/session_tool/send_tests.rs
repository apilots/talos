use super::*;
use talos_agent_api::{
    AgentMessageBlock, AgentMessageBlockContent, AgentMessageBlockStatus, AgentToolCall,
    AgentToolCallArguments,
};
use talos_tools::ToolPending;
use talos_types::{SandboxApprovalDecision, UserActionResponse, UserPermissionMode};

async fn commit_call(
    store: &WorkerExecutionStore,
    caller: &AgentSessionContext,
    args: serde_json::Value,
) {
    let message = AgentMessage {
        message_id: "tool-message".into(),
        turn_id: "live".into(),
        role: AgentMessageRole::Agent,
        status: AgentMessageStatus::Completed,
        created_at: 2,
        completed_at: Some(2),
        blocks: vec![AgentMessageBlock {
            block_id: "call-block".into(),
            status: AgentMessageBlockStatus::Completed,
            started_at: 2,
            completed_at: Some(2),
            content: AgentMessageBlockContent::ToolCall(AgentToolCall {
                call_id: "send-call".into(),
                name: "session".into(),
                arguments: AgentToolCallArguments::Complete { value: args.into() },
                progress: vec![],
            }),
        }],
    };
    store
        .append(
            caller,
            vec![AgentEvent {
                identity: AgentTurnRef::new(&caller.session_id, "live"),
                sequence: 2,
                occurred_at: 2,
                payload: AgentEventPayload::MessageCompleted(message.clone()),
            }],
            &AgentRunCheckpoint {
                last_sequence: 2,
                messages: vec![message],
                metrics: AgentRunMetrics::default(),
            },
            None,
        )
        .await
        .unwrap();
}

fn registry(store: Arc<WorkerExecutionStore>) -> ToolRegistry {
    let registry = ToolRegistry::new();
    talos_tools::register_core_local_tools(&registry);
    registry.set_session_control(Arc::new(WorkerSessionToolControl::for_test(store)));
    registry
}

#[tokio::test]
async fn committed_invocation_suspends_reopens_and_resumes_twice_with_one_receipt() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("worker.sqlite");
    let store = Arc::new(WorkerExecutionStore::open(&path).await.unwrap());
    let caller = session_ctx("caller", "alice", "ws-a");
    let target = session_ctx("target", "alice", "ws-b");
    seed_run(
        &store,
        &caller,
        "live",
        None,
        SessionTreeIdentity::Primary,
        1,
        true,
    )
    .await;
    seed_run(
        &store,
        &target,
        "busy",
        None,
        SessionTreeIdentity::Primary,
        1,
        true,
    )
    .await;
    let args = serde_json::json!({"action":"send","sessionId":"target","input":{"type":"text","text":"exact payload"}});
    commit_call(&store, &caller, args.clone()).await;
    let first_registry = registry(store.clone());
    let invocation = first_registry
        .build_function_invocation("send-call", "session", args.clone())
        .unwrap();
    let context = first_registry
        .build_context(
            "caller",
            "alice",
            Some(Arc::new(talos_config::AgentKernelConfig::default())),
        )
        .with_turn_id("live")
        .with_agent_id("agent-1")
        .with_sandbox_user_permission_mode(UserPermissionMode::AskForApproval);
    let ToolDispatchOutcome::Pending {
        pending:
            ToolPending::SandboxApproval {
                request_fingerprint,
                params,
            },
        ..
    } = first_registry
        .execute_invocation_with_context(invocation.clone(), context.clone())
        .await
        .unwrap()
    else {
        panic!("must suspend")
    };
    // Normal target progress does not invalidate the captured cancellation boundary.
    let progress = AgentMessage {
        message_id: "target-progress".into(),
        turn_id: "busy".into(),
        role: AgentMessageRole::Agent,
        status: AgentMessageStatus::Completed,
        blocks: vec![],
        created_at: 3,
        completed_at: Some(3),
    };
    store
        .append(
            &target,
            vec![AgentEvent {
                identity: AgentTurnRef::new("target", "busy"),
                sequence: 2,
                occurred_at: 3,
                payload: AgentEventPayload::MessageCompleted(progress.clone()),
            }],
            &AgentRunCheckpoint {
                last_sequence: 2,
                messages: vec![progress],
                metrics: AgentRunMetrics::default(),
            },
            None,
        )
        .await
        .unwrap();
    drop(context);
    drop(first_registry);
    drop(store);
    let store = Arc::new(WorkerExecutionStore::open(&path).await.unwrap());
    commit_approval(&store, &caller, params).await;
    let registry = Arc::new(registry(store.clone()));
    let context = registry
        .build_context(
            "caller",
            "alice",
            Some(Arc::new(talos_config::AgentKernelConfig::default())),
        )
        .with_turn_id("live")
        .with_agent_id("agent-1")
        .with_sandbox_user_permission_mode(UserPermissionMode::AskForApproval);

    context.set_user_action_response(
        "send-call",
        UserActionResponse::SandboxApproval(SandboxApprovalDecision::AllowOnce),
    );
    context.set_sandbox_approval_fingerprint("send-call", request_fingerprint);
    let mut receipts = vec![];
    for _ in 0..2 {
        let ToolDispatchOutcome::Executed { payload } = registry
            .execute_invocation_with_context(invocation.clone(), context.clone())
            .await
            .unwrap()
        else {
            panic!("must send")
        };
        receipts.push(payload.structured_content().unwrap().clone());
    }
    let mut retries = tokio::task::JoinSet::new();
    for _ in 0..100 {
        let registry = registry.clone();
        let invocation = invocation.clone();
        let context = context.clone();
        retries.spawn(async move {
            let ToolDispatchOutcome::Executed { payload } = registry
                .execute_invocation_with_context(invocation, context)
                .await
                .unwrap()
            else {
                panic!("must replay")
            };
            payload.structured_content().unwrap().clone()
        });
    }
    let mut retry_count = 0;
    while let Some(result) = retries.join_next().await {
        retry_count += 1;
        assert_eq!(result.unwrap(), receipts[0]);
    }
    assert_eq!(receipts[0], receipts[1]);
    if let Some(output) = std::env::var_os("TALOS_DELIVERY_TRACE_DIR") {
        std::fs::create_dir_all(&output).unwrap();
        let trace = serde_json::json!({"scenario":"committed invocation, real Tool dispatch suspension, reopen and typed resume",
            "caller":{"sessionId":"caller","turnId":"live","agentId":"agent-1"}, "callId":"send-call",
            "policy":"requireConfirmation", "approval":"allowOnce", "resumeReceipts":receipts,
            "concurrentRetries":retry_count});
        std::fs::write(
            std::path::Path::new(&output).join("tool-suspend-resume.json"),
            serde_json::to_vec_pretty(&trace).unwrap(),
        )
        .unwrap();
    }

    assert_eq!(receipts[0]["status"]["type"], "pending");
    let changed = registry.build_function_invocation("send-call", "session", serde_json::json!({"action":"send","sessionId":"target","input":{"type":"text","text":"changed"}})).unwrap();
    assert!(registry
        .execute_invocation_with_context(changed, context)
        .await
        .unwrap_err()
        .into_error()
        .is_code(ErrorCode::IdempotencyConflict));
}

#[tokio::test]
async fn trusted_live_invocation_can_send_before_message_completion() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(
        WorkerExecutionStore::open(&dir.path().join("worker.sqlite"))
            .await
            .unwrap(),
    );
    let caller = session_ctx("caller", "alice", "ws-a");
    seed_run(
        &store,
        &caller,
        "live",
        None,
        SessionTreeIdentity::Primary,
        1,
        true,
    )
    .await;
    let target = session_ctx("target", "alice", "ws-b");
    seed_run(
        &store,
        &target,
        "target-live",
        None,
        SessionTreeIdentity::Primary,
        1,
        true,
    )
    .await;
    let registry = registry(store);
    let invocation = registry.build_function_invocation("forged-call", "session", serde_json::json!({"action":"send","sessionId":"target","input":{"type":"text","text":"forged"}})).unwrap();
    let context = registry
        .build_context(
            "caller",
            "alice",
            Some(Arc::new(talos_config::AgentKernelConfig::default())),
        )
        .with_turn_id("live")
        .with_agent_id("agent-1")
        .with_sandbox_user_permission_mode(UserPermissionMode::FullAccess);
    assert!(matches!(
        registry
            .execute_invocation_with_context(invocation, context)
            .await
            .unwrap(),
        ToolDispatchOutcome::Executed { .. }
    ));
}

async fn commit_approval(
    store: &WorkerExecutionStore,
    caller: &AgentSessionContext,
    params: talos_types::SandboxApprovalParams,
) {
    let waiting = AgentEvent {
        identity: AgentTurnRef::new(&caller.session_id, "live"),
        sequence: 3,
        occurred_at: 3,
        payload: AgentEventPayload::WaitingForInput(
            talos_agent_api::AgentPendingInput::UserAction {
                action: talos_types::PendingUserAction {
                    action_id: "approval-action".into(),
                    call_id: "send-call".into(),
                    item_id: None,
                    state: talos_types::UserActionState::Pending,
                    params: talos_types::UserActionParams::SandboxApproval(params),
                },
            },
        ),
    };
    store
        .record_waiting_continuation(
            caller,
            &waiting.identity,
            3,
            &talos_agent_api::AgentContinuationRef {
                opaque_id: "approval-continuation".into(),
            },
        )
        .await
        .unwrap();
    store
        .append(
            caller,
            vec![waiting],
            &AgentRunCheckpoint {
                last_sequence: 3,
                messages: vec![],
                metrics: AgentRunMetrics::default(),
            },
            Some(AgentExecutionSettlement::WaitingForInput {
                metrics: AgentRunMetrics::default(),
            }),
        )
        .await
        .unwrap();
    let input = AgentMessage {
        message_id: "approval-response".into(),
        turn_id: "live".into(),
        role: AgentMessageRole::User,
        status: AgentMessageStatus::Completed,
        blocks: vec![AgentMessageBlock {
            block_id: "response-block".into(),
            status: AgentMessageBlockStatus::Completed,
            started_at: 4,
            completed_at: Some(4),
            content: AgentMessageBlockContent::UserContent(
                talos_types::AgentUserContent::UserActionResponse {
                    action_id: "approval-action".into(),
                    response: UserActionResponse::SandboxApproval(
                        SandboxApprovalDecision::AllowOnce,
                    ),
                },
            ),
        }],
        created_at: 4,
        completed_at: Some(4),
    };
    let prepared = store
        .latest_session_prepared_context(&caller.session_id, 0)
        .await
        .unwrap()
        .unwrap();
    let command = AgentExecutionCommand::Run {
        params: Box::new(AgentRunParams {
            subagent_limit: None,
            command: None,
            automation_origin: None,
            delivery_input: None,
            context: AgentContext {
                tree_identity: SessionTreeIdentity::Primary,
                history_cursor: None,
                session: caller.clone(),
                turn_id: "live".into(),
                project_id: prepared.project_id,
                working_directory: prepared.working_directory,
                environment: prepared.environment,
                model: prepared.model,
                model_selection: prepared.model_selection,
                permission_mode: prepared.permission_mode,
            },
            input: input.clone(),
            intent: AgentRunIntent::RespondUserAction,
        }),
    };
    store
        .admit(
            caller,
            &command,
            vec![AgentEvent {
                identity: AgentTurnRef::new(&caller.session_id, "live"),
                sequence: 4,
                occurred_at: 4,
                payload: AgentEventPayload::MessageCompleted(input),
            }],
            &AgentRunCheckpoint {
                last_sequence: 4,
                messages: vec![],
                metrics: AgentRunMetrics::default(),
            },
        )
        .await
        .unwrap();
}
