use super::*;
use talos_llm_provider::ToolDefinition;
use talos_tools::{
    default_governance_for_source, handlers::dynamic::DynamicToolFn, RegisteredToolSpec, Tool,
    ToolContext, ToolOutputPayload, ToolParallelism, ToolPayloadKind, ToolSource,
};

const REPLAY_STEER: &str = "Keep this second instruction after the first.";

#[derive(Default)]
struct RecordingStepPolicy {
    before_step_count: AtomicUsize,
    after_step_count: AtomicUsize,
}

struct LargeOutputTool;

impl GeneralTurnPolicy for RecordingStepPolicy {
    fn before_step_request(&self, request: &mut GeneralTurnStepRequest) -> TalosResult<()> {
        self.before_step_count.fetch_add(1, Ordering::SeqCst);
        request.max_tokens = Some(77);
        Ok(())
    }

    fn after_step_result(
        &self,
        result: &mut GeneralTurnStepResult,
    ) -> TalosResult<Option<GeneralTurnPolicyStop>> {
        self.after_step_count.fetch_add(1, Ordering::SeqCst);
        result.text = "stopped by policy".to_string();
        Ok(Some(GeneralTurnPolicyStop {
            output_text: result.text.clone(),
            stop_reason: StopReason::EndTurn,
        }))
    }
}

#[async_trait]
impl Tool for LargeOutputTool {
    fn name(&self) -> &str {
        "LargeOutput"
    }

    fn description(&self) -> &str {
        "Return a large deterministic payload for working context budget tests"
    }

    async fn execute_payload(
        &self,
        _input: Value,
        _context: ToolContext,
    ) -> TalosResult<ToolOutputPayload> {
        Ok(ToolOutputPayload::success_text(
            "large-output ".repeat(1_000),
        ))
    }
}

#[tokio::test]
async fn test_run_general_turn_bash_completes_directly() {
    let provider = Arc::new(exec_loop_provider());
    let tool_registry = Arc::new(ToolRegistry::new());
    register_core_local_tools(tool_registry.as_ref());

    let workspace_dir = test_workspace_dir();
    let memory_store = Arc::new(TestMemoryStore::new());
    let mut config = workspace_kernel_config(&workspace_dir);
    config.prompt.bootstrap.enabled = false;
    let mut ctx = build_ctx_with_stream_for_session("tool-loop-bash-direct", None);
    ctx.continuity_goal = Some("Use Bash".into());

    let result = run_general_turn(
        &mut ctx,
        "talos",
        "assistant",
        "Use Bash and continue from its completed result.",
        provider.clone(),
        tool_registry.clone(),
        tool_registry,
        memory_store.clone(),
        &config,
        skill_options_from_config(&workspace_dir, &config),
    )
    .await
    .expect("general turn should succeed");

    let continuity = ctx.session.state.continuity.as_ref().unwrap();
    assert_eq!(continuity.recent_goal, "Use Bash");
    assert_eq!(continuity.tool_summaries[0].tool_name, "Bash");
    assert!(result.output_text().contains("done:ok"));
    assert_eq!(result.metrics().tool_calls, 1);
    assert_eq!(result.metrics().tool_successes, 1);
    assert_eq!(result.metrics().tool_errors, 0);
    assert_eq!(
        result.usage(),
        &TokenUsage {
            input_tokens: 150,
            output_tokens: 30,
            total_tokens: 180,
            reasoning_tokens: Some(8),
            ..TokenUsage::default()
        }
    );
    assert_eq!(
        result.last_model_usage,
        TokenUsage {
            input_tokens: 90,
            output_tokens: 20,
            total_tokens: 110,
            reasoning_tokens: Some(5),
            ..TokenUsage::default()
        }
    );
    assert!(result
        .output_items()
        .iter()
        .any(|item| matches!(item, KernelRunItem::ToolResult { .. })));
    assert_eq!(provider.round.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn test_run_general_turn_fails_before_provider_when_working_context_remains_too_large() {
    let provider = Arc::new(ScriptedProvider::new(
        "working-context-budget",
        |round, request| match round {
            0 => Ok(tool_response(
                request.model,
                "Call the large output tool.",
                ReasoningOutput::default(),
                (0..3)
                    .map(|index| {
                        FunctionCall::new(
                            format!("call-large-output-{index}"),
                            "LargeOutput",
                            json!({}),
                        )
                    })
                    .collect(),
            )),
            _ => panic!("working context budget should fail before another provider request"),
        },
    ));
    let tool_registry = Arc::new(ToolRegistry::new());
    tool_registry.register(Arc::new(LargeOutputTool));

    let workspace_dir = test_workspace_dir();
    let memory_store = Arc::new(TestMemoryStore::new());
    let mut config = AgentKernelConfig::default();
    config.prompt.bootstrap.enabled = false;
    config.workspace_dir = workspace_dir.to_string_lossy().to_string();
    config.prompt.window.compaction_buffer_tokens = 8;
    config.prompt.window.reserved_output_tokens =
        talos_config::ReservedOutputPolicy::Fixed { tokens: 32 };
    config.compaction.tool_output_keep_last = 1;
    configure_test_skill_root(&mut config, &workspace_dir);
    let mut ctx = build_ctx_with_stream_for_session("working-context-budget", None);
    // The initial prompt fits. Several individually bounded tool results still
    // exceed the window while their latest complete exchange must be retained.
    ctx.selected_model_info.model.context_window = 2_048;

    let error = run_general_turn(
        &mut ctx,
        "talos",
        "assistant",
        "Call the large output tool and continue.",
        provider.clone(),
        tool_registry.clone(),
        tool_registry,
        memory_store.clone(),
        &config,
        skill_options_from_config(&workspace_dir, &config),
    )
    .await
    .expect_err("oversized working context should fail before the next provider request");

    assert!(
        error
            .to_string()
            .contains("working context budget remains exhausted before model request"),
        "{error}"
    );
    assert_eq!(
        provider.round.load(Ordering::SeqCst),
        1,
        "provider should only receive the initial tool-call request: {error}"
    );
}

#[tokio::test]
async fn test_run_general_turn_stops_on_pending_dynamic_tool_result() {
    let tool_registry = Arc::new(ToolRegistry::new());
    let dynamic_spec = RegisteredToolSpec::new(
        ToolDefinition::new(
            "echo_test",
            "External dynamic echo tool",
            Some(json!({
                "type": "object",
                "properties": {
                    "message": { "type": "string" }
                }
            })),
        ),
        ToolSource::Dynamic,
        ToolPayloadKind::Function,
        ToolParallelism::ParallelSafe,
        false,
        default_governance_for_source(ToolSource::Dynamic),
    );
    tool_registry.register_external_dynamic_tool(dynamic_spec);

    let workspace_dir = test_workspace_dir();
    let memory_store = Arc::new(TestMemoryStore::new());
    let mut config = workspace_kernel_config(&workspace_dir);
    config.prompt.bootstrap.enabled = false;
    let mut ctx = build_ctx_with_stream_for_session("tool-loop-pending-dynamic", None);

    let provider = Arc::new(ScriptedProvider::new(
        "dynamic-loop",
        |round, request| match round {
            0 => Ok(tool_response(
                request.model,
                "Request dynamic tool result.",
                ReasoningOutput {
                    display_text: vec!["prepare dynamic tool call".to_string()],
                    continuation: Some(ReasoningContinuation::Text(
                        "dynamic provider continuation".to_string(),
                    )),
                },
                vec![FunctionCall::new(
                    "call_dynamic",
                    "echo_test",
                    json!({ "message": "ping" }),
                )],
            )),
            _ => panic!("dynamic flow should stop before a second model round"),
        },
    ));
    let result = run_general_turn(
        &mut ctx,
        "talos",
        "assistant",
        "Use the external dynamic echo tool.",
        provider.clone(),
        tool_registry.clone(),
        tool_registry,
        memory_store.clone(),
        &config,
        skill_options_from_config(&workspace_dir, &config),
    )
    .await
    .expect("general turn should succeed");

    assert!(result.output_text().is_empty());
    assert_eq!(result.stop_reason(), StopReason::WaitingUserAction);
    assert_eq!(result.metrics().tool_calls, 1);
    assert_eq!(result.metrics().tool_successes, 0);
    assert_eq!(result.metrics().tool_errors, 0);
    assert_eq!(result.metrics().model_rounds, 1);
    let GeneralTurnOutcome::Waiting {
        ref pending_action, ..
    } = result.outcome
    else {
        panic!("dynamic tool result should remain pending");
    };
    assert_eq!(
        pending_action.reasoning_continuation,
        Some(ReasoningContinuation::Text(
            "dynamic provider continuation".to_string()
        ))
    );
    assert!(
        result.output_items().iter().all(|item| !matches!(
            item,
            KernelRunItem::ToolResult { .. } | KernelRunItem::OutputText { .. }
        )),
        "pending dynamic requests should not be emitted as terminal tool results"
    );
    assert_eq!(provider.round.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn test_run_general_turn_activates_external_tool_with_tool_search_in_same_turn() {
    let tool_registry = Arc::new(ToolRegistry::new());
    register_core_local_tools(tool_registry.as_ref());
    let dynamic_spec = RegisteredToolSpec::new(
        ToolDefinition::new(
            "echo_test",
            "External dynamic echo tool",
            Some(json!({
                "type": "object",
                "properties": {
                    "message": { "type": "string" }
                }
            })),
        ),
        ToolSource::Dynamic,
        ToolPayloadKind::Function,
        ToolParallelism::ParallelSafe,
        false,
        default_governance_for_source(ToolSource::Dynamic),
    );
    let dynamic_fn: DynamicToolFn = Arc::new(|_args, _ctx| {
        Box::pin(async move { Ok(ToolOutputPayload::success_text("dynamic pong")) })
    });
    tool_registry.register_dynamic_tool(dynamic_spec, dynamic_fn);

    let workspace_dir = test_workspace_dir();
    let memory_store = Arc::new(TestMemoryStore::new());
    let mut config = workspace_kernel_config(&workspace_dir);
    config.prompt.bootstrap.enabled = false;
    let mut ctx = build_ctx_with_stream_for_session("tool-loop-tool-search-activation", None);

    let provider = Arc::new(ScriptedProvider::new(
        "tool-search-activation",
        |round, request| {
            let tool_names = request
                .tools
                .as_ref()
                .map(|tools| {
                    tools
                        .iter()
                        .map(|tool| tool.name.clone())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            match round {
                0 => {
                    assert!(tool_names.contains(&"ToolSearch".to_string()));
                    assert!(!tool_names.contains(&"echo_test".to_string()));
                    Ok(tool_response(
                        request.model,
                        "",
                        ReasoningOutput {
                            display_text: vec!["find the requested tool".to_string()],
                            continuation: Some(ReasoningContinuation::Text(
                                "provider continuation".to_string(),
                            )),
                        },
                        vec![FunctionCall::new(
                            "call_search",
                            "ToolSearch",
                            json!({ "query": "echo_test" }),
                        )],
                    ))
                }
                1 => {
                    let tool_call_message = request
                        .messages
                        .iter()
                        .find(|message| {
                            message.role == talos_llm_provider::Role::Assistant
                                && message.tool_calls.as_ref().is_some_and(|calls| {
                                    calls.iter().any(|call| call.id == "call_search")
                                })
                        })
                        .expect("assistant tool-call message should be replayed");
                    assert_eq!(
                        tool_call_message.reasoning_continuation,
                        Some(ReasoningContinuation::Text(
                            "provider continuation".to_string()
                        ))
                    );
                    assert!(tool_names.contains(&"echo_test".to_string()));
                    Ok(tool_response(
                        request.model,
                        "",
                        ReasoningOutput::default(),
                        vec![FunctionCall::new(
                            "call_echo",
                            "echo_test",
                            json!({ "message": "ping" }),
                        )],
                    ))
                }
                2 => {
                    let tool_message = request
                        .messages
                        .iter()
                        .find(|message| {
                            message.role == talos_llm_provider::Role::Tool
                                && message.tool_call_id.as_deref() == Some("call_echo")
                                && message.name.as_deref() == Some("echo_test")
                        })
                        .expect(
                            "activated dynamic tool result should be in the next model request",
                        );
                    assert!(tool_message.content.contains("dynamic pong"));
                    Ok(stop_response(request.model, "activated done"))
                }
                other => panic!("unexpected model round {other}"),
            }
        },
    ));
    let result = run_general_turn(
        &mut ctx,
        "talos",
        "assistant",
        "Find and use the external echo tool.",
        provider.clone(),
        tool_registry.clone(),
        tool_registry,
        memory_store,
        &config,
        skill_options_from_config(&workspace_dir, &config),
    )
    .await
    .expect("general turn should succeed");

    assert_eq!(result.output_text(), "activated done");
    assert_eq!(provider.round.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn test_execute_general_turn_loop_uses_policy_step_hooks() {
    let tool_registry = Arc::new(ToolRegistry::new());
    let workspace_dir = test_workspace_dir();
    let mut config = workspace_kernel_config(&workspace_dir);
    config.prompt.bootstrap.enabled = false;
    let provider = Arc::new(ScriptedProvider::new("policy-step", |round, request| {
        assert_eq!(round, 0, "policy stop should end after one model step");
        assert_eq!(
            request.max_tokens,
            Some(77),
            "policy should be able to adjust the model step request"
        );
        Ok(stop_response(request.model, "provider text"))
    }));
    let policy = Arc::new(RecordingStepPolicy::default());
    let prepared = prepared_general_turn(
        "s1",
        "i1",
        vec![ChatMessage::user("Stop from policy.")],
        "s-policy",
        None,
    );

    let result = execute_general_turn_loop_with_policy(
        prepared,
        provider.clone(),
        tool_registry,
        &config,
        None,
        policy.clone(),
    )
    .await
    .expect("general turn policy should stop the loop");

    assert_eq!(result.output_text, "stopped by policy");
    assert_eq!(result.stop_reason, StopReason::EndTurn);
    assert_eq!(provider.round.load(Ordering::SeqCst), 1);
    assert_eq!(policy.before_step_count.load(Ordering::SeqCst), 1);
    assert_eq!(policy.after_step_count.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn test_execute_general_turn_loop_replays_dynamic_resume_before_model_step() {
    let tool_registry = Arc::new(ToolRegistry::new());
    let dynamic_spec = RegisteredToolSpec::new(
        ToolDefinition::new(
            "echo_test",
            "External dynamic echo tool",
            Some(json!({
                "type": "object",
                "properties": {
                    "message": { "type": "string" }
                }
            })),
        ),
        ToolSource::Dynamic,
        ToolPayloadKind::Function,
        ToolParallelism::ParallelSafe,
        false,
        default_governance_for_source(ToolSource::Dynamic),
    );
    tool_registry.register_external_dynamic_tool(dynamic_spec);

    let workspace_dir = test_workspace_dir();
    let mut config = workspace_kernel_config(&workspace_dir);
    config.prompt.bootstrap.enabled = false;
    let provider = Arc::new(ScriptedProvider::new("dynamic-resume", |round, request| {
        assert_eq!(round, 0, "resume should continue directly to model loop");
        let tool_message = request
            .messages
            .iter()
            .find(|message| {
                message.role == talos_llm_provider::Role::Tool
                    && message.tool_call_id.as_deref() == Some("call_dynamic")
                    && message.name.as_deref() == Some("echo_test")
            })
            .expect("dynamic resume should replay tool result before model step");
        assert!(tool_message.content.contains("dynamic pong"));
        let assistant_message = request
            .messages
            .iter()
            .find(|message| {
                message.role == talos_llm_provider::Role::Assistant
                    && message
                        .tool_calls
                        .as_ref()
                        .is_some_and(|calls| calls.iter().any(|call| call.id == "call_dynamic"))
            })
            .expect("dynamic resume should replay assistant tool call before its result");
        assert_eq!(
            assistant_message.reasoning_continuation,
            Some(ReasoningContinuation::Text(
                "dynamic provider continuation".to_string()
            ))
        );
        Ok(stop_response(
            request.model,
            "Final answer after dynamic pong.",
        ))
    }));
    let recorder = Arc::new(PreparedToolRecorder::default());
    let prepared = prepared_general_turn(
        "s1",
        "i1",
        vec![ChatMessage::user(
            "Continue after external dynamic tool result.",
        )],
        "s-dynamic-resume",
        Some(recorder.clone()),
    );
    let resume = AgentKernelContinuation::UserAction(AgentKernelUserActionContinuation {
        call_id: "call_dynamic".to_string(),
        tool_name: "echo_test".to_string(),
        response: talos_types::UserActionResponse::DynamicToolResult(
            talos_types::DynamicToolResult {
                output: "dynamic pong".to_string(),
                success: true,
            },
        ),
        sandbox_request_fingerprint: None,
        original_call: Some(AgentKernelContinuationToolCall {
            item_id: None,
            call_id: "call_dynamic".to_string(),
            tool_name: "echo_test".to_string(),
            arguments: json!({ "message": "ping" }).into(),
            reasoning_continuation: Some(ReasoningContinuation::Text(
                "dynamic provider continuation".to_string(),
            )),
        }),
        tool_calls: vec![FunctionCall::new(
            "call_dynamic",
            "echo_test",
            json!({ "message": "ping" }),
        )],
        tool_messages: Vec::new(),
        deferred_tool_calls: Vec::new(),
        deferred_inputs: None,
        replay_dynamic_tool_results: HashMap::new(),
        execution_metrics: TurnExecutionMetrics {
            model_rounds: 1,
            tool_calls: 1,
            stop_reason: talos_types::talos::StopReason::WaitingUserAction,
            ..TurnExecutionMetrics::default()
        },
    });

    let result = execute_general_turn_loop_with_resume(
        prepared,
        provider.clone(),
        tool_registry.clone(),
        &config,
        Some(resume),
    )
    .await
    .expect("general turn resume should succeed");

    assert_eq!(result.output_text, "Final answer after dynamic pong.");
    assert_eq!(result.stop_reason, StopReason::EndTurn);
    assert_eq!(result.metrics.tool_calls, 1);
    assert_eq!(result.metrics.tool_successes, 1);
    assert_eq!(result.metrics.tool_errors, 0);
    assert_eq!(result.metrics.model_rounds, 2);
    assert!(result.output_items.iter().any(|item| matches!(
        item,
        KernelRunItem::ToolResult { call_id, tool_name, .. }
            if call_id == "call_dynamic" && tool_name == "echo_test"
    )));
    assert_eq!(provider.round.load(Ordering::SeqCst), 1);
    let prepared = recorder.0.lock().unwrap();
    assert_eq!(prepared.len(), 1);
    assert_eq!(prepared[0].tool_call_id.as_deref(), Some("call_dynamic"));
    assert!(prepared[0].content.contains("dynamic pong"));
}

#[tokio::test]
async fn live_input_waits_for_the_original_tool_batch_across_user_actions() {
    let tool_registry = Arc::new(ToolRegistry::new());
    talos_tools::register_core_local_tools(tool_registry.as_ref());
    let workspace_dir = test_workspace_dir();
    let memory_store = Arc::new(TestMemoryStore::new());
    let mut config = workspace_kernel_config(&workspace_dir);
    config.prompt.bootstrap.enabled = false;
    let mut ctx = build_ctx_with_stream_for_session("question-pending", None);
    memory_store.set_session_id(ctx.session_id.clone());
    ctx.session_prompt_context_source = memory_store.clone();
    ctx.session_artifact_store = memory_store.clone();
    ctx.memory_progress_store = memory_store.clone();
    ctx.transcript_service = memory_store.clone();

    let (sender, receiver) = mpsc::channel(1);
    let (ack_tx, ack_rx) = tokio::sync::oneshot::channel();
    let steer = crate::UserInput {
        text: "Keep this instruction after the answers.".to_string(),
        file_ids: Vec::new(),
    };

    let pending_delivery = Mutex::new(Some(crate::ActiveTurnInputDelivery::new(
        test_active_input(steer.clone()),
        ack_tx,
    )));
    let initial = super::super::run_general_turn_with_resume(
        &mut ctx,
        "talos",
        "assistant",
        "Ask a question before proceeding.",
        Arc::new(ScriptedProvider::new("question", move |round, request| {
            assert_eq!(round, 0);
            let delivery = pending_delivery.lock().unwrap().take().unwrap();
            assert!(sender.try_send(delivery).is_ok());
            Ok(tool_response(
                request.model,
                "",
                ReasoningOutput {
                    display_text: vec!["ask for execution mode".to_string()],
                    continuation: Some(ReasoningContinuation::Text(
                        "question continuation".to_string(),
                    )),
                },
                vec![FunctionCall::new(
                    "call-question",
                    "AskUserQuestion",
                    execution_mode_question_args(),
                )],
            ))
        })),
        tool_registry.clone(),
        tool_registry.clone(),
        memory_store.clone(),
        missing_user_workspace_memory(),
        &config,
        None,
        Some(skill_options_from_config(&workspace_dir, &config)),
        Some(receiver),
        crate::test_run_tasks(),
    )
    .await
    .expect("question should suspend the turn");
    let mut initial_metrics = initial.metrics().clone();
    let GeneralTurnOutcome::Waiting { pending_action, .. } = initial.outcome else {
        panic!("question should produce one pending user action");
    };
    let mut pending = *pending_action;
    ack_rx
        .await
        .expect("the waiting turn retained the admitted input");
    assert_eq!(pending.deferred_inputs, vec![steer.clone()]);
    let session = memory_store
        .load_session(
            &ctx.session_id,
            Some(&ctx.invocation_id),
            Some(ExecutionBranch::ReactiveLoop),
        )
        .await
        .unwrap();
    let persisted = session
        .events
        .iter()
        .find_map(|event| match &event.payload {
            KernelTranscriptPayload::UserActionRequest { payload }
                if payload.action_id == pending.action_id =>
            {
                Some(&payload.deferred_inputs)
            }
            _ => None,
        });
    assert_eq!(
        persisted.map(Vec::as_slice),
        Some(std::slice::from_ref(&steer))
    );
    assert!(matches!(
        pending.params,
        talos_types::UserActionParams::Question(ref params)
            if params.options.len() == 2 && params.question == "How should the agent proceed?"
    ));

    let prepared = prepared_general_turn(
        "s-question",
        "turn-question",
        vec![ChatMessage::user("Continue after the answer.")],
        "s-question",
        None,
    );
    let deferred_calls = ["call-question-2", "call-question-3"]
        .into_iter()
        .map(|call_id| {
            FunctionCall::new(call_id, "AskUserQuestion", execution_mode_question_args())
        })
        .collect::<Vec<_>>();
    let second_call = deferred_calls[0].clone();
    let third_call = deferred_calls[1].clone();
    pending.tool_calls.extend(deferred_calls.clone());
    pending.deferred_tool_calls = deferred_calls;
    initial_metrics.tool_calls = 3;
    let replay_steer = crate::UserInput {
        text: REPLAY_STEER.to_string(),
        file_ids: Vec::new(),
    };
    let (sender, receiver) = mpsc::channel(1);
    let (ack_tx, mut ack_rx) = tokio::sync::oneshot::channel();
    sender
        .try_send(crate::ActiveTurnInputDelivery::new(
            test_active_input(replay_steer.clone()),
            ack_tx,
        ))
        .unwrap();
    let result = execute_general_turn_loop_with_resume(
        PreparedGeneralTurn {
            message_rx: Some(Arc::new(Mutex::new(receiver))),
            ..prepared.clone()
        },
        Arc::new(NoopLlmProvider),
        tool_registry,
        &config,
        Some(question_resume(pending, initial_metrics)),
    )
    .await
    .expect("first answer should advance to the second question");
    assert_eq!(result.stop_reason, StopReason::WaitingUserAction);
    let pending = result
        .pending_user_action
        .expect("second question should remain pending");
    assert_eq!(pending.call_id, second_call.id);
    assert_eq!(ack_rx.try_recv(), Ok(()));
    assert_eq!(
        pending.deferred_inputs,
        vec![steer.clone(), replay_steer.clone()]
    );
    assert_eq!(pending.deferred_tool_calls, vec![third_call.clone()]);
    assert_eq!(
        pending.reasoning_continuation,
        Some(ReasoningContinuation::Text(
            "question continuation".to_string()
        ))
    );
    let first_resume_metrics = result.metrics.clone();

    let result = execute_general_turn_loop_with_resume(
        prepared.clone(),
        Arc::new(NoopLlmProvider),
        Arc::new({
            let registry = ToolRegistry::new();
            talos_tools::register_core_local_tools(&registry);
            registry
        }),
        &config,
        Some(question_resume(pending, first_resume_metrics)),
    )
    .await
    .expect("second answer should advance to the third question");
    assert_eq!(result.stop_reason, StopReason::WaitingUserAction);
    let pending = result
        .pending_user_action
        .expect("third question should remain pending");
    assert_eq!(pending.call_id, third_call.id);
    assert_eq!(pending.deferred_inputs, vec![steer, replay_steer]);
    assert!(pending.deferred_tool_calls.is_empty());
    assert_eq!(
        pending.reasoning_continuation,
        Some(ReasoningContinuation::Text(
            "question continuation".to_string()
        ))
    );
    let second_resume_metrics = result.metrics.clone();

    let registry = Arc::new(ToolRegistry::new());
    talos_tools::register_core_local_tools(registry.as_ref());
    let result = execute_general_turn_loop_with_resume(
        prepared,
        Arc::new(ScriptedProvider::new("question", |round, request| {
            assert_eq!(round, 0);
            let tool_messages = request
                .messages
                .iter()
                .filter(|message| {
                    message.role == talos_llm_provider::Role::Tool
                        && message.name.as_deref() == Some("AskUserQuestion")
                })
                .collect::<Vec<_>>();
            assert_eq!(tool_messages.len(), 3);
            assert_eq!(
                tool_messages
                    .iter()
                    .filter_map(|message| message.tool_call_id.as_deref())
                    .collect::<Vec<_>>(),
                vec!["call-question", "call-question-2", "call-question-3"]
            );
            assert!(tool_messages.iter().all(|message| {
                message.content.contains("selectedOption")
                    && message.content.contains("plan")
                    && message.content.contains("How should the agent proceed?")
            }));
            let last_tool = request
                .messages
                .iter()
                .rposition(|message| message.tool_call_id.as_deref() == Some("call-question-3"))
                .expect("third tool result must be replayed");
            assert_eq!(
                request.messages[last_tool + 1].content,
                "Keep this instruction after the answers."
            );
            assert_eq!(request.messages[last_tool + 2].content, REPLAY_STEER);
            let assistant_message = request
                .messages
                .iter()
                .find(|message| {
                    message.role == talos_llm_provider::Role::Assistant
                        && message.tool_calls.as_ref().is_some_and(|calls| {
                            calls.iter().any(|call| call.name == "AskUserQuestion")
                        })
                })
                .expect("question resume should preserve its assistant tool call");
            assert_eq!(
                assistant_message
                    .tool_calls
                    .as_ref()
                    .expect("assistant tool calls")
                    .iter()
                    .map(|call| call.id.as_str())
                    .collect::<Vec<_>>(),
                vec!["call-question", "call-question-2", "call-question-3"]
            );
            assert_eq!(
                assistant_message.reasoning_continuation,
                Some(ReasoningContinuation::Text(
                    "question continuation".to_string()
                ))
            );
            Ok(stop_response(request.model, "Proceeding with a plan."))
        })),
        registry,
        &config,
        Some(question_resume(pending, second_resume_metrics)),
    )
    .await
    .expect("third answer should continue the turn");
    assert_eq!(result.output_text, "Proceeding with a plan.");
    assert_eq!(result.stop_reason, StopReason::EndTurn);
    assert_eq!(result.metrics.tool_calls, 3);
    assert_eq!(result.metrics.tool_successes, 3);
    assert_eq!(result.metrics.tool_errors, 0);
    assert_eq!(result.metrics.model_rounds, 2);
}

#[tokio::test]
async fn ask_user_form_suspends_and_resumes_through_kernel_tool_loop() {
    let tool_registry = Arc::new(ToolRegistry::new());
    talos_tools::register_core_local_tools(tool_registry.as_ref());
    let workspace_dir = test_workspace_dir();
    let memory_store = Arc::new(TestMemoryStore::new());
    let mut config = workspace_kernel_config(&workspace_dir);
    config.prompt.bootstrap.enabled = false;
    let mut ctx = build_ctx_with_stream_for_session("s-form", None);
    memory_store.set_session_id(ctx.session_id.clone());
    ctx.session_prompt_context_source = memory_store.clone();
    ctx.session_artifact_store = memory_store.clone();
    ctx.memory_progress_store = memory_store.clone();
    ctx.transcript_service = memory_store.clone();
    let form_args = json!({
        "title": "Deploy Form",
        "fields": [{
            "name": "replicas",
            "label": "Replicas",
            "required": true,
            "kind": { "type": "number", "integer": true, "minimum": 1, "maximum": 5 }
        }]
    });
    let initial = super::super::run_general_turn_with_resume(
        &mut ctx,
        "talos",
        "assistant",
        "Collect deployment form.",
        Arc::new(ScriptedProvider::new("form", move |round, request| {
            assert_eq!(round, 0);
            Ok(tool_response(
                request.model,
                "",
                ReasoningOutput::default(),
                vec![FunctionCall::new(
                    "call-form",
                    "AskUserForm",
                    form_args.clone(),
                )],
            ))
        })),
        tool_registry.clone(),
        tool_registry.clone(),
        memory_store,
        missing_user_workspace_memory(),
        &config,
        None,
        Some(skill_options_from_config(&workspace_dir, &config)),
        None,
        crate::test_run_tasks(),
    )
    .await
    .expect("form should suspend the turn");
    let initial_metrics = initial.metrics().clone();
    let GeneralTurnOutcome::Waiting { pending_action, .. } = initial.outcome else {
        panic!("form should produce one pending user action");
    };
    let pending = *pending_action;
    assert!(matches!(
        pending.params,
        talos_types::UserActionParams::Form(ref form) if form.title == "Deploy Form"
    ));

    let prepared = prepared_general_turn(
        "s-form",
        "turn-form",
        vec![ChatMessage::user("Continue after form.")],
        "s-form",
        None,
    );
    let resume = AgentKernelContinuation::UserAction(AgentKernelUserActionContinuation {
        call_id: pending.call_id.clone(),
        tool_name: pending.tool_name.clone(),
        response: talos_types::UserActionResponse::Form(talos_types::UserFormResponse::Submitted {
            values: std::collections::BTreeMap::from([(
                "replicas".into(),
                talos_types::UserFormValue::Number(talos_types::UserFormNumber::new(3.0).unwrap()),
            )]),
        }),
        sandbox_request_fingerprint: None,
        original_call: Some(AgentKernelContinuationToolCall {
            item_id: None,
            call_id: pending.call_id,
            tool_name: pending.tool_name,
            arguments: pending.arguments.into(),
            reasoning_continuation: None,
        }),
        tool_calls: pending.tool_calls,
        tool_messages: pending.tool_messages,
        deferred_tool_calls: pending.deferred_tool_calls,
        deferred_inputs: crate::DeferredTurnInputs::new(Vec::new(), |_| async { Ok(Vec::new()) }),
        replay_dynamic_tool_results: HashMap::new(),
        execution_metrics: initial_metrics,
    });
    let resumed = execute_general_turn_loop_with_resume(
        prepared,
        Arc::new(ScriptedProvider::new("form", |round, request| {
            assert_eq!(round, 0);
            let tool_msg = request
                .messages
                .iter()
                .find(|m| {
                    m.role == talos_llm_provider::Role::Tool
                        && m.name.as_deref() == Some("AskUserForm")
                })
                .expect("form tool result must be replayed");
            assert!(tool_msg.content.contains("submitted"));
            assert!(tool_msg.content.contains("replicas"));
            Ok(stop_response(request.model, "Deployed with 3 replicas."))
        })),
        tool_registry,
        &config,
        Some(resume),
    )
    .await
    .expect("form resume should complete the turn");
    assert_eq!(resumed.output_text, "Deployed with 3 replicas.");
    assert_eq!(resumed.stop_reason, StopReason::EndTurn);
}

fn execution_mode_question_args() -> serde_json::Value {
    json!({
        "header": "Execution Mode",
        "question": "How should the agent proceed?",
        "options": [
            {"id": "plan", "label": "Plan", "description": "Think first"},
            {"id": "direct", "label": "Direct", "description": "Act now"}
        ]
    })
}

fn question_resume(
    pending: PendingUserActionRequest,
    execution_metrics: TurnExecutionMetrics,
) -> AgentKernelContinuation {
    let PendingUserActionRequest {
        call_id,
        tool_name,
        arguments,
        sandbox_request_fingerprint,
        reasoning_continuation,
        tool_calls,
        tool_messages,
        deferred_tool_calls,
        deferred_inputs,
        ..
    } = pending;
    AgentKernelContinuation::UserAction(AgentKernelUserActionContinuation {
        call_id: call_id.clone(),
        tool_name: tool_name.clone(),
        response: talos_types::UserActionResponse::Question(
            talos_types::QuestionAnswer::SelectedOption {
                option_id: "plan".to_string(),
            },
        ),
        sandbox_request_fingerprint,
        original_call: Some(AgentKernelContinuationToolCall {
            item_id: None,
            call_id,
            tool_name,
            arguments: arguments.into(),
            reasoning_continuation,
        }),
        tool_calls,
        tool_messages,
        deferred_tool_calls,
        deferred_inputs: crate::DeferredTurnInputs::new(deferred_inputs, |inputs| async {
            Ok(inputs.into_iter().map(test_active_input).collect())
        }),
        replay_dynamic_tool_results: HashMap::new(),
        execution_metrics,
    })
}

fn test_active_input(input: crate::UserInput) -> crate::ActiveTurnInput {
    crate::ActiveTurnInput {
        message: ChatMessage::user(input.text.clone()),
        input,
        attachment_tokens: 0,
        browser_uploads: Vec::new(),
    }
}

#[derive(Debug, Default)]
struct PreparedToolRecorder(Mutex<Vec<ChatMessage>>);
impl crate::trajectory::KernelTrajectoryRecorder for PreparedToolRecorder {
    fn prepared_tool_result(&self, message: &ChatMessage) {
        self.0.lock().unwrap().push(message.clone());
    }
    fn start_model(
        &self,
        _: crate::trajectory::KernelObservedPurpose,
        _: &str,
        _: &ChatRequest,
    ) -> Option<Arc<dyn crate::trajectory::KernelModelObservation>> {
        None
    }
}
