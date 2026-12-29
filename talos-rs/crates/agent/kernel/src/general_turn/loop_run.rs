use super::*;
use crate::InputBoundary;
mod steering;
use steering::{
    apply_running_messages, pending_messages, take_final_messages, take_running_messages,
    SteeringCandidate,
};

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
            if state.pending_user_action.is_some() {
                return Ok((String::new(), stop_reason));
            }
        }

        let mut finalization = state.context.guard.forced_finalization();
        let mut previous_answer = None;
        let (final_text, stop_reason) = loop {
            let cause = finalization.take();
            let instruction = cause.as_ref().map(super::guard::finalization_instruction);
            // A steer can disappear after a final answer while preparing its
            // continuation. Seal only when both inboxes are still empty.
            if let Some(answer) = previous_answer.take() {
                let (late, has_pending) = take_final_messages(&prepared).await?;
                if !late.is_empty() {
                    apply_running_messages(&prepared, &mut state, late).await?;
                } else if has_pending {
                    previous_answer = Some(answer);
                } else {
                    break answer;
                }
            }
            let received = prepare_model_context(
                &prepared,
                &mut state,
                &kernel_config,
                tool_executor_port.as_ref(),
                llm_provider.as_ref(),
                instruction.as_ref(),
            )
            .await?;
            if received {
                previous_answer = None;
            }
            let Some(candidate) = SteeringCandidate::prepare(
                &prepared,
                &mut state,
                &kernel_config,
                instruction.as_ref(),
            )
            .await?
            else {
                finalization = cause;
                continue;
            };
            if previous_answer.is_some() && candidate.is_empty() {
                continue;
            }
            let request = if let Some(instruction) = instruction {
                super::guard::finalization_request(
                    super::step_request::model_messages(
                        &prepared,
                        &state,
                        kernel_config.compaction.retrieved_memories_keep,
                        kernel_config.compaction.retrieved_memory_max_chars,
                    ),
                    prepared.selected_model.clone(),
                    prepared.stream_tx.clone(),
                    state.context.round,
                    instruction,
                    prepared.trajectory.clone(),
                )
            } else {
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
                step_request
            };
            if prepared.run_tasks.cancellation().is_requested() {
                return Err(TalosError::new(
                    talos_error::ErrorCode::Cancelled,
                    "Agent Kernel cancellation requested",
                ));
            }
            if !candidate.dispatch(&prepared, &mut state).await? {
                finalization = cause;
                continue;
            }
            previous_answer = None;
            state.context.round = state.context.round.saturating_add(1);
            let mut step = execute_general_turn_step(request, llm_provider.clone()).await?;
            if matches!(cause, Some(ForcedFinalizationCause::EmptySummary))
                && step.text.trim().is_empty()
            {
                step.text = super::guard::FALLBACK_SALVAGE_RESPONSE.into();
            }
            let policy_stop = policy.after_step_result(&mut step)?;
            apply_general_turn_step(&mut state, &step);
            emit_turn_metrics_stream_event(&prepared, &state, StopReason::EndTurn).await;
            if let Some(stop) = policy_stop {
                break (stop.output_text, stop.stop_reason);
            }
            record_tool_round(&mut state.context.guard, &step);
            if matches!(step.disposition, GeneralTurnStepDisposition::FinalResponse) {
                let empty = should_force_finalization_for_empty_response(
                    state.context.tool_call_count,
                    &step,
                );
                let (messages, has_pending) = if empty {
                    (
                        take_running_messages(&prepared, InputBoundary::BeforeModel).await?,
                        !pending_messages(&prepared).await?.is_empty(),
                    )
                } else {
                    take_final_messages(&prepared).await?
                };
                if empty && messages.is_empty() && !has_pending {
                    finalization = Some(if cause.is_some() {
                        ForcedFinalizationCause::EmptySummary
                    } else {
                        ForcedFinalizationCause::EmptyFinalResponseAfterTools
                    });
                    continue;
                }
                state.context.entries.push(
                    ChatMessage::assistant(step.text.clone())
                        .with_input_origin(RUNTIME_ORIGIN)
                        .into(),
                );
                if !messages.is_empty() {
                    apply_running_messages(&prepared, &mut state, messages).await?;
                    continue;
                }
                let stop_reason = match step.model_finish_reason {
                    ModelFinishReason::Length => StopReason::ModelOutputLimit,
                    _ => StopReason::EndTurn,
                };
                if has_pending {
                    if !empty {
                        previous_answer = Some((step.text, stop_reason));
                    }
                    continue;
                }
                break (step.text, stop_reason);
            }

            let mut tool_batch = if prepared.stream_tx.is_some() {
                super::tool_batch::collect_bounded_tool_batch(
                    step.streamed_tool_outputs,
                    &step.tool_calls,
                    kernel_config.tool_result_max_bytes,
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
            if state.pending_user_action.is_some() {
                break (String::new(), StopReason::WaitingUserAction);
            }
            if let Some(stop) = policy_stop {
                break (stop.output_text, stop.stop_reason);
            }
            finalization = state.context.guard.forced_finalization();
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

    if let Some(pending) = &mut state.pending_user_action {
        pending
            .deferred_inputs
            .extend(take_running_messages(&prepared, InputBoundary::Waiting).await?);
        state.context.check_batch(pending)?;
        state.context.bind_tools(
            &prepared,
            tool_executor_port.as_ref(),
            std::iter::once(pending.tool_name.as_str()).chain(
                pending
                    .deferred_tool_calls
                    .iter()
                    .map(|call| call.name.as_str()),
            ),
        )?;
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
    instruction: Option<&ChatMessage>,
) -> TalosResult<bool> {
    let mut messages = take_running_messages(prepared, InputBoundary::BeforeModel).await?;
    let mut received = false;
    loop {
        received |= !messages.is_empty();
        apply_running_messages(prepared, state, messages).await?;
        super::attachments::limit_tool_images(prepared, &mut state.context.entries);
        enforce_working_context_budget(prepared, state, config, instruction).await?;
        super::attachments::resolve_tool_images(
            prepared,
            &mut state.context.entries,
            tools,
            provider,
        )
        .await?;
        // Include admissions that completed during file I/O before sending the request.
        messages = take_running_messages(prepared, InputBoundary::BeforeModel).await?;
        if messages.is_empty() {
            return Ok(received);
        }
    }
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
    super::working_context::check_resume_budget(prepared, &state.context, &pending)?;
    let unavailable_tools = state
        .context
        .restore_tools(prepared, tool_executor_port.as_ref())?;
    if matches!(
        resume.response,
        talos_types::UserActionResponse::ExternalPermission(_)
    ) {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "Kernel does not support external permission responses",
        ));
    }
    let user_action_responses =
        std::collections::HashMap::from([(pending.call_id.clone(), resume.response)]);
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
    if let Some(next) = &mut state.pending_user_action {
        next.deferred_inputs = pending.deferred_inputs;
    } else {
        apply_running_messages(prepared, state, pending.deferred_inputs).await?;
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
