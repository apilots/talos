use super::*;

#[cfg(test)]
pub async fn execute_general_turn_loop(
    prepared: PreparedGeneralTurn,
    llm_provider: Arc<dyn LlmProvider>,
    tool_executor_port: Arc<dyn ToolExecutorPort>,
    kernel_config: &AgentKernelConfig,
) -> TalosResult<ExecutedTurnArtifacts> {
    execute_general_turn_loop_with_resume(
        prepared,
        llm_provider,
        tool_executor_port,
        kernel_config,
        None,
    )
    .await
}

pub async fn execute_general_turn_loop_with_resume(
    prepared: PreparedGeneralTurn,
    llm_provider: Arc<dyn LlmProvider>,
    tool_executor_port: Arc<dyn ToolExecutorPort>,
    kernel_config: &AgentKernelConfig,
    resume: Option<AgentKernelContinuation>,
) -> TalosResult<ExecutedTurnArtifacts> {
    execute_general_turn_loop_with_policy(
        prepared,
        llm_provider,
        tool_executor_port,
        kernel_config,
        resume,
        general_turn_policy_for_config(kernel_config),
    )
    .await
}

fn general_turn_policy_for_config(kernel_config: &AgentKernelConfig) -> Arc<dyn GeneralTurnPolicy> {
    match kernel_config.planner_mode {
        talos_config::PlannerMode::BuiltIn => Arc::new(BuiltInGeneralTurnPolicy),
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn execute_general_turn_loop_with_policy(
    prepared: PreparedGeneralTurn,
    llm_provider: Arc<dyn LlmProvider>,
    tool_executor_port: Arc<dyn ToolExecutorPort>,
    kernel_config: &AgentKernelConfig,
    resume: Option<AgentKernelContinuation>,
    policy: Arc<dyn GeneralTurnPolicy>,
) -> TalosResult<ExecutedTurnArtifacts> {
    let mut state = GeneralTurnLoopState::new(&prepared);
    let execution_settings = crate::KernelExecutionSettings::try_from(kernel_config)?;
    let tool_executor = crate::ToolExecutorFactory::build(execution_settings.tool_execution_mode);
    let kernel_config = Arc::new(kernel_config.clone());
    let command_risk_assessor: Arc<dyn talos_tools::CommandRiskAssessor> =
        Arc::new(talos_tools::LlmCommandRiskAssessor::new(
            llm_provider.clone(),
            prepared.selected_model.clone(),
        ));
    let mut tool_loop_guard = ToolLoopGuardState::default();

    let result: TalosResult<(String, StopReason)> = async {
        if let Some(resume) = resume {
            apply_general_turn_resume(
                &prepared,
                tool_executor.clone(),
                tool_executor_port.clone(),
                kernel_config.clone(),
                &mut state,
                resume,
                policy.clone(),
                command_risk_assessor.clone(),
            )
            .await?;
            let stop_reason = if state.pending_user_action.is_some() {
                StopReason::WaitingUserAction
            } else {
                StopReason::EndTurn
            };
            emit_turn_metrics_stream_event(&prepared, &state, stop_reason).await;
            if let Some(pending) = &mut state.pending_user_action {
                defer_running_messages(pending, take_running_messages(&prepared)?);
                return Ok((String::new(), stop_reason));
            }
        }

        let (final_text, stop_reason) = loop {
            let messages = take_running_messages(&prepared)?;
            apply_running_messages(&prepared, &mut state, messages).await;
            super::attachments::limit_tool_images(&prepared, &mut state.messages);
            enforce_working_context_budget(&prepared, &mut state, kernel_config.as_ref()).await?;
            super::attachments::resolve_tool_images(
                &prepared,
                &mut state.messages,
                tool_executor_port.as_ref(),
                llm_provider.as_ref(),
            )
            .await?;
            let tool_definitions = tool_executor_port
                .get_tool_definitions_for_request(&prepared.tool_selection_request);
            let mut step_request = build_general_turn_step_request(
                &prepared,
                &state,
                tool_definitions,
                execution_settings.tool_execution_mode == crate::ToolExecutionMode::Parallel,
                kernel_config.compaction.retrieved_memories_keep,
                kernel_config.compaction.retrieved_memory_max_chars,
            );
            if prepared.stream_tx.is_some() {
                step_request.streaming_tool_execution = Some(StreamingToolExecutionConfig {
                    execution_mode: execution_settings.tool_execution_mode,
                    max_parallelism: kernel_config.tool_parallelism,
                    execution_context: ToolExecutionContext {
                        registration: prepared.registration.clone(),
                        browser_uploads: prepared
                            .browser_uploads
                            .iter()
                            .chain(&state.browser_uploads)
                            .cloned()
                            .collect(),
                        session_id: prepared.session_id.clone(),
                        turn_id: prepared.invocation_id.clone(),
                        agent_id: prepared.agent_id.clone(),
                        workspace_id: prepared.workspace_id.clone(),
                        user_id: prepared.user_id.clone(),
                        project_root: prepared.project_root.clone(),
                        kernel_config: kernel_config.clone(),
                        dynamic_tool_results: std::collections::HashMap::new(),
                        user_action_responses: std::collections::HashMap::new(),
                        sandbox_approval_fingerprints: std::collections::HashMap::new(),
                        command_risk_assessor: Some(command_risk_assessor.clone()),
                        run_tasks: prepared.run_tasks.clone(),
                    },
                    tool_registry: tool_executor_port.clone(),
                });
            }
            policy.before_step_request(&mut step_request)?;
            state.round = state.round.saturating_add(1);
            let mut step = execute_general_turn_step(step_request, llm_provider.clone()).await?;
            if let Some(policy_stop) = policy.after_step_result(&mut step)? {
                apply_general_turn_step(&mut state, &step);
                break (policy_stop.output_text, policy_stop.stop_reason);
            }
            let step_text = step.text.clone();
            let step_disposition = step.disposition;
            let mut pending_messages = take_running_messages(&prepared)?;
            if !pending_messages.is_empty() && step.tool_calls.is_empty() {
                apply_general_turn_step(&mut state, &step);
                state
                    .messages
                    .push(ChatMessage::assistant(step_text).with_input_origin(
                        talos_llm_provider::MessageInputOrigin {
                            kind: talos_llm_provider::MessageInputKind::Context,
                            source: talos_llm_provider::MessageInputSource::Runtime,
                        },
                    ));
                apply_running_messages(&prepared, &mut state, pending_messages).await;
                emit_turn_metrics_stream_event(&prepared, &state, StopReason::EndTurn).await;
                continue;
            }
            if let Some(cause) = should_force_finalization_for_step(&mut tool_loop_guard, &step) {
                let mut messages = prepared.messages.clone();
                messages.extend(state.messages.clone());
                let forced_step = run_forced_finalization_step(
                    messages,
                    prepared.selected_model.clone(),
                    llm_provider.clone(),
                    prepared.stream_tx.clone(),
                    &mut state.round,
                    cause.clone(),
                    prepared.trajectory.clone(),
                )
                .await?;
                apply_general_turn_step(&mut state, &forced_step);
                break (
                    forced_step.text.clone(),
                    stop_reason_for_forced_finalization(cause),
                );
            }
            apply_general_turn_step(&mut state, &step);
            emit_turn_metrics_stream_event(&prepared, &state, StopReason::EndTurn).await;

            if should_force_finalization_for_empty_response(state.tool_call_count, &step) {
                let mut messages = prepared.messages.clone();
                messages.extend(state.messages.clone());
                let forced_step = run_forced_finalization_step(
                    messages,
                    prepared.selected_model.clone(),
                    llm_provider.clone(),
                    prepared.stream_tx.clone(),
                    &mut state.round,
                    ForcedFinalizationCause::EmptyFinalResponseAfterTools,
                    prepared.trajectory.clone(),
                )
                .await?;
                apply_general_turn_step(&mut state, &forced_step);
                break (
                    forced_step.text.clone(),
                    stop_reason_for_forced_finalization(
                        ForcedFinalizationCause::EmptyFinalResponseAfterTools,
                    ),
                );
            }

            if matches!(step_disposition, GeneralTurnStepDisposition::FinalResponse) {
                state
                    .messages
                    .push(ChatMessage::assistant(step_text.clone()).with_input_origin(
                        talos_llm_provider::MessageInputOrigin {
                            kind: talos_llm_provider::MessageInputKind::Context,
                            source: talos_llm_provider::MessageInputSource::Runtime,
                        },
                    ));
                let stop_reason = match step.model_finish_reason {
                    ModelFinishReason::Length => StopReason::ModelOutputLimit,
                    ModelFinishReason::Stop | ModelFinishReason::Other => StopReason::EndTurn,
                    ModelFinishReason::ToolCalls => StopReason::EndTurn,
                };
                break (step_text, stop_reason);
            }

            let mut tool_batch = if prepared.stream_tx.is_some() {
                super::tool_batch::collect_general_turn_tool_batch_for_calls(
                    step.streamed_tool_outputs.clone(),
                    &step.tool_calls,
                )?
            } else {
                execute_general_turn_tool_batch(
                    &prepared,
                    &state.browser_uploads,
                    tool_executor.clone(),
                    tool_executor_port.clone(),
                    kernel_config.clone(),
                    &prepared.user_id,
                    &step.tool_calls,
                    std::collections::HashMap::new(),
                    std::collections::HashMap::new(),
                    std::collections::HashMap::new(),
                    command_risk_assessor.clone(),
                    prepared.stream_tx.as_ref(),
                )
                .await?
            };
            if let Some(observer) = &prepared.trajectory {
                for message in &tool_batch.tool_messages {
                    observer.prepared_tool_result(message);
                }
            }
            if let Some(pending) = &mut tool_batch.pending_user_action {
                pending.reasoning_continuation = step.reasoning.continuation.clone();
            }
            let policy_stop = policy.after_tool_batch(&mut tool_batch)?;
            emit_pending_user_action_stream_events(&prepared, &tool_batch).await;
            apply_general_turn_tool_batch(&mut state, &tool_batch, kernel_config.as_ref());
            let tool_batch_stop_reason = if tool_batch.pending_user_action.is_some() {
                StopReason::WaitingUserAction
            } else {
                StopReason::EndTurn
            };
            emit_turn_metrics_stream_event(&prepared, &state, tool_batch_stop_reason).await;
            pending_messages.extend(take_running_messages(&prepared)?);

            if let Some(pending) = &mut state.pending_user_action {
                // Keep the tool exchange open. Replay admitted input after its results.
                defer_running_messages(pending, pending_messages);
                break policy_stop.map_or((String::new(), StopReason::WaitingUserAction), |stop| {
                    (stop.output_text, stop.stop_reason)
                });
            }
            let received_messages = !pending_messages.is_empty();
            apply_running_messages(&prepared, &mut state, pending_messages).await;

            if let Some(policy_stop) = policy_stop {
                break (policy_stop.output_text, policy_stop.stop_reason);
            }

            if received_messages {
                continue;
            }
        };

        Ok((final_text, stop_reason))
    }
    .await;
    let (final_text, stop_reason) = match result {
        Ok(result) => result,
        Err(error) => {
            // Keep the original failure and publish the latest attempted-round time.
            emit_turn_metrics_stream_event(&prepared, &state, StopReason::EndTurn).await;
            return Err(error);
        }
    };

    let executed = finalize_general_turn_artifacts(state, final_text, stop_reason);
    emit_general_turn_finalization_stream(&prepared, &executed).await;
    Ok(executed)
}

fn take_running_messages(
    prepared: &PreparedGeneralTurn,
) -> TalosResult<Vec<crate::ActiveTurnInputDelivery>> {
    let Some(receiver) = &prepared.message_rx else {
        return Ok(Vec::new());
    };
    let mut receiver = receiver
        .lock()
        .map_err(|_| TalosError::internal("active turn message input lock poisoned"))?;
    let mut messages = Vec::new();
    while let Ok(message) = receiver.try_recv() {
        messages.push(message);
    }
    Ok(messages)
}

fn defer_running_messages(
    pending: &mut PendingUserActionRequest,
    messages: Vec<crate::ActiveTurnInputDelivery>,
) {
    pending.deferred_inputs.extend(
        messages
            .into_iter()
            .map(|delivery| delivery.acknowledge().input),
    );
}

async fn apply_running_messages(
    prepared: &PreparedGeneralTurn,
    state: &mut GeneralTurnLoopState,
    messages: Vec<crate::ActiveTurnInputDelivery>,
) {
    for delivery in messages {
        emit_live_input_boundary(prepared, &delivery.input().input).await;
        append_running_message(state, delivery.acknowledge());
    }
}

async fn emit_live_input_boundary(prepared: &PreparedGeneralTurn, input: &crate::UserInput) {
    emit_stream_event(
        prepared.stream_tx.as_ref(),
        AgentKernelEventPayload::UserInput(input.clone()),
    )
    .await;
}

fn append_running_message(state: &mut GeneralTurnLoopState, message: crate::ActiveTurnInput) {
    state.browser_uploads.extend(message.browser_uploads);
    state.active_turn_attachment_tokens = state
        .active_turn_attachment_tokens
        .saturating_add(message.attachment_tokens);
    state.messages.push(message.message);
    state.output_items.push(KernelRunItem::UserInput {
        text: message.input.text,
        file_ids: message.input.file_ids,
    });
}

async fn emit_turn_metrics_stream_event(
    prepared: &PreparedGeneralTurn,
    state: &GeneralTurnLoopState,
    stop_reason: StopReason,
) {
    emit_stream_event(
        prepared.stream_tx.as_ref(),
        AgentKernelEventPayload::TurnMetrics(crate::TurnMetricsStreamData {
            metrics: build_turn_execution_metrics(state, stop_reason),
            usage: state.usage.clone(),
            context: None,
        }),
    )
    .await;
}

#[allow(clippy::too_many_arguments)]
async fn apply_general_turn_resume(
    prepared: &PreparedGeneralTurn,
    tool_executor: Arc<dyn ToolExecutor>,
    tool_executor_port: Arc<dyn ToolExecutorPort>,
    kernel_config: Arc<AgentKernelConfig>,
    state: &mut GeneralTurnLoopState,
    resume: AgentKernelContinuation,
    policy: Arc<dyn GeneralTurnPolicy>,
    command_risk_assessor: Arc<dyn talos_tools::CommandRiskAssessor>,
) -> TalosResult<()> {
    let AgentKernelContinuation::UserAction(mut resume) = resume;
    state.restore_execution_metrics(&resume.execution_metrics);
    policy.before_user_action_resume(&mut resume)?;
    let original_call = resume
        .original_call
        .unwrap_or_else(|| AgentKernelContinuationToolCall {
            item_id: None,
            call_id: resume.call_id.clone(),
            tool_name: resume.tool_name.clone(),
            arguments: Value::Null.into(),
            reasoning_continuation: None,
        });
    let mut replay_dynamic_tool_results = resume.replay_dynamic_tool_results;
    let mut user_action_responses = std::collections::HashMap::new();
    match &resume.response {
        talos_types::UserActionResponse::DynamicToolResult(result) => {
            replay_dynamic_tool_results.insert(
                resume.call_id.clone(),
                crate::execution::ReplayDynamicToolResult {
                    output: result.output.clone(),
                    success: result.success,
                },
            );
        }
        talos_types::UserActionResponse::Question(_) => {
            user_action_responses.insert(resume.call_id.clone(), resume.response);
        }
        talos_types::UserActionResponse::SandboxApproval(_) => {
            user_action_responses.insert(resume.call_id.clone(), resume.response.clone());
        }
        talos_types::UserActionResponse::ExternalPermission(_)
        | talos_types::UserActionResponse::ExternalForm(_)
        | talos_types::UserActionResponse::ExternalUrl(_) => {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Kernel continuations do not accept external Agent permissions.",
            ));
        }
    }
    let mut remaining_tool_calls = vec![FunctionCall::new(
        original_call.call_id,
        original_call.tool_name,
        Value::from(original_call.arguments),
    )];
    remaining_tool_calls.extend(resume.deferred_tool_calls);
    let reasoning_continuation = original_call.reasoning_continuation;
    let mut assistant_message =
        ChatMessage::assistant_with_tool_calls("", resume.tool_calls.clone());
    if let Some(continuation) = reasoning_continuation.clone() {
        assistant_message = assistant_message.with_reasoning_continuation(continuation);
    }
    state.messages.push(assistant_message);
    state.messages.extend(resume.tool_messages.clone());
    let mut replay_batch = execute_general_turn_tool_batch(
        prepared,
        &state.browser_uploads,
        tool_executor,
        tool_executor_port,
        kernel_config.clone(),
        &prepared.user_id,
        &remaining_tool_calls,
        replay_dynamic_tool_results,
        user_action_responses,
        resume
            .sandbox_request_fingerprint
            .map(|fingerprint| std::collections::HashMap::from([(resume.call_id, fingerprint)]))
            .unwrap_or_default(),
        command_risk_assessor,
        prepared.stream_tx.as_ref(),
    )
    .await?;
    if let Some(observer) = &prepared.trajectory {
        for message in &replay_batch.tool_messages {
            observer.prepared_tool_result(message);
        }
    }
    if let Some(pending) = &mut replay_batch.pending_user_action {
        pending.reasoning_continuation = reasoning_continuation;
        pending.tool_calls = resume.tool_calls;
        let mut tool_messages = resume.tool_messages;
        tool_messages.extend(replay_batch.tool_messages.clone());
        pending.tool_messages = tool_messages;
    }
    emit_pending_user_action_stream_events(prepared, &replay_batch).await;
    apply_general_turn_tool_batch(state, &replay_batch, kernel_config.as_ref());
    if let Some(deferred) = resume.deferred_inputs {
        if let Some(pending) = &mut state.pending_user_action {
            pending.deferred_inputs = deferred.inputs;
        } else {
            for message in (deferred.prepare)(deferred.inputs).await? {
                emit_live_input_boundary(prepared, &message.input).await;
                append_running_message(state, message);
            }
        }
    }
    Ok(())
}

async fn emit_pending_user_action_stream_events(
    prepared: &PreparedGeneralTurn,
    tool_batch: &GeneralTurnToolBatch,
) {
    let Some(tx) = prepared.stream_tx.as_ref() else {
        return;
    };
    if let Some(action) = &tool_batch.pending_user_action {
        let _ = tx
            .send(AgentKernelEvent::new(
                AgentKernelEventPayload::UserActionRequest(UserActionRequestStreamData {
                    action_id: action.action_id.clone(),
                    call_id: action.call_id.clone(),
                    tool_name: action.tool_name.clone(),
                    arguments: action.arguments.clone(),
                    params: action.params.clone(),
                    sandbox_request_fingerprint: action.sandbox_request_fingerprint.clone(),
                }),
            ))
            .await;
    }
}
