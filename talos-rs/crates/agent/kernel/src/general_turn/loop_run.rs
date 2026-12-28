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
        Box::default(),
        None,
    )
    .await
}

pub async fn execute_general_turn_loop_with_resume(
    prepared: PreparedGeneralTurn,
    llm_provider: Arc<dyn LlmProvider>,
    tool_executor_port: Arc<dyn ToolExecutorPort>,
    kernel_config: &AgentKernelConfig,
    context: Box<TurnContext>,
    resume: Option<AgentKernelUserActionContinuation>,
) -> TalosResult<ExecutedTurnArtifacts> {
    execute_general_turn_loop_with_policy(
        prepared,
        llm_provider,
        tool_executor_port,
        kernel_config,
        context,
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
    context: Box<TurnContext>,
    resume: Option<AgentKernelUserActionContinuation>,
    policy: Arc<dyn GeneralTurnPolicy>,
) -> TalosResult<ExecutedTurnArtifacts> {
    let mut state = GeneralTurnLoopState::new(context);
    if resume.is_none() {
        state.context.usage = prepared.maintenance_usage.clone();
    }
    let execution_settings = crate::KernelExecutionSettings::try_from(kernel_config)?;
    let kernel_config = Arc::new(kernel_config.clone());
    let command_risk_assessor: Arc<dyn talos_tools::CommandRiskAssessor> =
        Arc::new(talos_tools::LlmCommandRiskAssessor::new(
            llm_provider.clone(),
            prepared.selected_model.clone(),
        ));

    let result: TalosResult<(String, StopReason)> = async {
        let mut unavailable_tools = std::collections::BTreeSet::new();
        if let Some(resume) = resume {
            // Reauthorize files before dispatch. Only trim complete exchanges
            // at the normal model boundary, after all pending results arrive.
            super::attachments::bind_wait_images(
                &prepared,
                &mut state.context.entries,
                tool_executor_port.as_ref(),
                true,
            )
            .await?;
            unavailable_tools = apply_general_turn_resume(
                &prepared,
                execution_settings.tool_execution_mode,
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
            prepare_model_context(
                &prepared,
                &mut state,
                &kernel_config,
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
                        browser_uploads: state.context.uploads(&prepared.browser_uploads),
                        session_id: prepared.session_id.clone(),
                        turn_id: prepared.invocation_id.clone(),
                        provider_kind: prepared.provider_kind,
                        bound_agent_id: prepared.bound_agent_id.clone(),
                        workspace_id: prepared.workspace_id.clone(),
                        user_id: prepared.user_id.clone(),
                        project_root: prepared.project_root.clone(),
                        kernel_config: kernel_config.clone(),
                        dynamic_tool_results: std::collections::HashMap::new(),
                        user_action_responses: std::collections::HashMap::new(),
                        unavailable_tools: unavailable_tools.clone(),
                        sandbox_approval_fingerprints: std::collections::HashMap::new(),
                        command_risk_assessor: Some(command_risk_assessor.clone()),
                        run_tasks: prepared.run_tasks.clone(),
                    },
                    tool_registry: tool_executor_port.clone(),
                });
            }
            policy.before_step_request(&mut step_request)?;
            state.context.round = state.context.round.saturating_add(1);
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
                state.context.entries.push(
                    ChatMessage::assistant(step_text)
                        .with_input_origin(RUNTIME_ORIGIN)
                        .into(),
                );
                apply_running_messages(&prepared, &mut state, pending_messages).await;
                emit_turn_metrics_stream_event(&prepared, &state, StopReason::EndTurn).await;
                continue;
            }
            if let Some(cause) = should_force_finalization_for_step(&mut state.context.guard, &step)
            {
                let messages = super::step_request::model_messages(
                    &prepared,
                    &state,
                    kernel_config.compaction.retrieved_memories_keep,
                    kernel_config.compaction.retrieved_memory_max_chars,
                );
                let forced_step = run_forced_finalization_step(
                    messages,
                    prepared.selected_model.clone(),
                    llm_provider.clone(),
                    prepared.stream_tx.clone(),
                    &mut state.context.round,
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

            if should_force_finalization_for_empty_response(state.context.tool_call_count, &step) {
                let messages = super::step_request::model_messages(
                    &prepared,
                    &state,
                    kernel_config.compaction.retrieved_memories_keep,
                    kernel_config.compaction.retrieved_memory_max_chars,
                );
                let forced_step = run_forced_finalization_step(
                    messages,
                    prepared.selected_model.clone(),
                    llm_provider.clone(),
                    prepared.stream_tx.clone(),
                    &mut state.context.round,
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
                state.context.entries.push(
                    ChatMessage::assistant(step_text.clone())
                        .with_input_origin(RUNTIME_ORIGIN)
                        .into(),
                );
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
                    state.context.uploads(&prepared.browser_uploads),
                    execution_settings.tool_execution_mode,
                    tool_executor_port.clone(),
                    kernel_config.clone(),
                    &prepared.user_id,
                    &step.tool_calls,
                    std::collections::HashMap::new(),
                    std::collections::HashMap::new(),
                    unavailable_tools.clone(),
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

    if let Some(pending) = &state.pending_user_action {
        state.context.check_batch(pending)?;
        state
            .context
            .save_activations(&prepared, tool_executor_port.as_ref())?;
        super::attachments::bind_wait_images(
            &prepared,
            &mut state.context.entries,
            tool_executor_port.as_ref(),
            false,
        )
        .await?;
    }
    let executed = finalize_general_turn_artifacts(state, final_text, stop_reason);
    emit_general_turn_finalization_stream(&prepared, &executed).await;
    Ok(executed)
}

async fn prepare_model_context(
    prepared: &PreparedGeneralTurn,
    state: &mut GeneralTurnLoopState,
    config: &AgentKernelConfig,
    tools: &dyn ToolExecutorPort,
    provider: &dyn LlmProvider,
) -> TalosResult<()> {
    super::attachments::limit_tool_images(prepared, &mut state.context.entries);
    enforce_working_context_budget(prepared, state, config).await?;
    super::attachments::resolve_tool_images(prepared, &mut state.context.entries, tools, provider)
        .await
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
    state.output_items.push(KernelRunItem::UserInput {
        text: message.input.text.clone(),
        file_ids: message.input.file_ids.clone(),
    });
    state.context.entries.push(Entry::live(message));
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
            usage: state.context.usage.clone(),
            context: None,
        }),
    )
    .await;
}

#[allow(clippy::too_many_arguments)]
async fn apply_general_turn_resume(
    prepared: &PreparedGeneralTurn,
    execution_mode: crate::ToolExecutionMode,
    tool_executor_port: Arc<dyn ToolExecutorPort>,
    kernel_config: Arc<AgentKernelConfig>,
    state: &mut GeneralTurnLoopState,
    mut resume: AgentKernelUserActionContinuation,
    policy: Arc<dyn GeneralTurnPolicy>,
    command_risk_assessor: Arc<dyn talos_tools::CommandRiskAssessor>,
) -> TalosResult<std::collections::BTreeSet<String>> {
    policy.before_user_action_resume(&mut resume)?;
    let pending = *resume.pending;
    state.context.check_batch(&pending)?;
    let unavailable_tools = state
        .context
        .restore_activations(prepared, tool_executor_port.as_ref())?;
    let mut replay_dynamic_tool_results = std::collections::HashMap::new();
    let mut user_action_responses = std::collections::HashMap::new();
    match &resume.response {
        talos_types::UserActionResponse::DynamicToolResult(result) => {
            replay_dynamic_tool_results.insert(
                pending.call_id.clone(),
                crate::execution::ReplayDynamicToolResult {
                    output: result.output.clone(),
                    success: result.success,
                },
            );
        }
        talos_types::UserActionResponse::Question(_)
        | talos_types::UserActionResponse::Form(_)
        | talos_types::UserActionResponse::SandboxApproval(_) => {
            user_action_responses.insert(pending.call_id.clone(), resume.response.clone());
        }
        talos_types::UserActionResponse::ExternalPermission(_) => {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Kernel does not support external permission responses",
            ));
        }
    }
    let mut remaining_tool_calls = vec![FunctionCall::new(
        pending.call_id.clone(),
        pending.tool_name,
        pending.arguments,
    )];
    remaining_tool_calls.extend(pending.deferred_tool_calls);
    let replay_batch = execute_general_turn_tool_batch(
        prepared,
        state.context.uploads(&prepared.browser_uploads),
        execution_mode,
        tool_executor_port,
        kernel_config.clone(),
        &prepared.user_id,
        &remaining_tool_calls,
        replay_dynamic_tool_results,
        user_action_responses,
        unavailable_tools.clone(),
        pending
            .sandbox_request_fingerprint
            .map(|fingerprint| std::collections::HashMap::from([(pending.call_id, fingerprint)]))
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
    emit_pending_user_action_stream_events(prepared, &replay_batch).await;
    apply_general_turn_tool_batch(state, &replay_batch, kernel_config.as_ref());
    state.context.order_resumed_results()?;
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
    Ok(unavailable_tools)
}

async fn emit_pending_user_action_stream_events(
    prepared: &PreparedGeneralTurn,
    tool_batch: &GeneralTurnToolBatch,
) {
    let Some(tx) = prepared.stream_tx.as_ref() else {
        return;
    };
    if let Some(action) = &tool_batch.pending_user_action {
        let Some(params) = &action.params else {
            return;
        };
        let _ = tx
            .send(AgentKernelEvent::new(
                AgentKernelEventPayload::UserActionRequest(UserActionRequestStreamData {
                    reply: None,
                    action_id: action.action_id.clone(),
                    call_id: action.call_id.clone(),
                    tool_name: action.tool_name.clone(),
                    arguments: action.arguments.clone(),
                    params: params.clone(),
                    sandbox_request_fingerprint: action.sandbox_request_fingerprint.clone(),
                }),
            ))
            .await;
    }
}
