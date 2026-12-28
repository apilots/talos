use super::step_output::emit_assistant_text_for_step;
use super::*;
use crate::{
    AssistantTextCommittedStreamData, ToolArgsDeltaStreamData, ToolExecutionOutput,
    ToolProgressDeltaStreamData, ToolProgressKind, ToolStreamKey,
};
use std::collections::BTreeSet;

#[derive(Debug, Default)]
struct PendingToolCall {
    id: Option<String>,
    name: Option<String>,
    arguments_buffer: String,
    final_arguments: Option<Value>,
}

#[derive(Debug, Clone)]
enum ActiveModelBlock {
    Reasoning,
    AssistantText { index: usize },
    ToolCall { index: usize },
}

struct StreamedAssistantText {
    item_key: KernelStreamItemKey,
    phase: AssistantTextPhase,
    text: String,
}

#[derive(Debug, Default)]
pub(crate) struct StreamRound {
    pub(crate) content: String,
    pub(crate) reasoning: ReasoningOutput,
    pub(crate) tool_calls: Vec<FunctionCall>,
    pub(crate) streamed_tool_outputs: Vec<ToolExecutionOutput>,
    pub(crate) finish_reason: Option<String>,
    pub(crate) usage: TokenUsage,
    pub(crate) assistant_text_streamed: bool,
    pub(crate) final_answer_streamed: bool,
    pub(crate) execution_summary_streamed: bool,
}

fn finalize_tool_calls(
    round: u32,
    pending_calls: BTreeMap<usize, PendingToolCall>,
) -> TalosResult<Vec<FunctionCall>> {
    let mut calls = Vec::new();

    for (index, call) in pending_calls {
        let name = required_tool_name(round, index, call.name)?;

        let id = normalized_tool_call_id(round, index, call.id);
        let raw_arguments = call.arguments_buffer;
        let arguments = if let Some(value) = call.final_arguments {
            value
        } else if raw_arguments.trim().is_empty() {
            serde_json::json!({})
        } else {
            serde_json::from_str::<Value>(&raw_arguments)
                .unwrap_or_else(|_| Value::String(raw_arguments.clone()))
        };

        let mut call = FunctionCall::new(id, name, arguments);
        if !raw_arguments.is_empty() && call.arguments.as_str() == Some(raw_arguments.as_str()) {
            call.arguments_text = Some(raw_arguments);
        }
        calls.push(call);
    }

    Ok(calls)
}

fn required_tool_name(round: u32, index: usize, name: Option<String>) -> TalosResult<String> {
    name.filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            provider_protocol_violation(format!(
                "tool call {round}:{index} completed without a tool name"
            ))
        })
}

fn normalized_tool_call_id(round: u32, index: usize, id: Option<String>) -> String {
    id.filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| format!("tool-{}-{}", round, index))
}

fn resolve_assistant_text_phase(output_phase: ModelOutputPhase) -> AssistantTextPhase {
    match output_phase {
        ModelOutputPhase::Unknown => AssistantTextPhase::Unknown,
        ModelOutputPhase::Commentary => AssistantTextPhase::Commentary,
        ModelOutputPhase::FinalAnswer => AssistantTextPhase::FinalAnswer,
    }
}

fn provider_protocol_violation(message: impl Into<String>) -> TalosError {
    TalosError::internal("provider protocol violation; technical details were withheld.")
        .context(format!("provider protocol violation: {}", message.into()))
}

fn ensure_not_after_final(final_answer_started: bool, event: &str) -> TalosResult<()> {
    if final_answer_started {
        return Err(provider_protocol_violation(format!(
            "{event} received after final answer started"
        )));
    }
    Ok(())
}

async fn prepare_final_answer(
    model_item_id: &str,
    final_answer_started: bool,
    has_tool_calls: bool,
    active_blocks: &mut BTreeMap<String, ActiveModelBlock>,
    completed_blocks: &mut BTreeSet<String>,
    assistant_items: &[StreamedAssistantText],
    stream_tx: Option<&mpsc::Sender<AgentKernelEvent>>,
) -> TalosResult<()> {
    if final_answer_started {
        return Err(provider_protocol_violation(
            "multiple final answer blocks in one stream",
        ));
    }
    if has_tool_calls {
        return Err(provider_protocol_violation(
            "final answer started after tool call was emitted in same round",
        ));
    }
    let active_ids: Vec<String> = active_blocks
        .keys()
        .filter(|id| id.as_str() != model_item_id)
        .cloned()
        .collect();
    for model_item_id in active_ids {
        let Some(block) = active_blocks.remove(&model_item_id) else {
            continue;
        };
        completed_blocks.insert(model_item_id);
        if let ActiveModelBlock::AssistantText { index } = block {
            emit_stream_event(
                stream_tx,
                AgentKernelEventPayload::AssistantTextCompleted(AssistantTextCompletedStreamData {
                    item_key: assistant_items[index].item_key.clone(),
                }),
            )
            .await;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn stream_round(
    llm_provider: Arc<dyn LlmProvider>,
    request: ChatRequest,
    round: u32,
    call_mode: KernelModelCallMode,
    _pre_final_execution_summary: Option<String>,
    stream_tx: Option<&mpsc::Sender<AgentKernelEvent>>,
    streaming_tool_execution: Option<StreamingToolExecutionConfig>,
    observation: Option<Arc<dyn crate::trajectory::KernelModelObservation>>,
) -> TalosResult<StreamRound> {
    let mut stream = llm_provider.stream_model_blocks(request).await?;
    let mut streamed_reasoning = String::new();
    let mut completed_reasoning: Option<ReasoningOutput> = None;
    let mut finish_reason = None;
    let mut pending_calls: BTreeMap<usize, PendingToolCall> = BTreeMap::new();
    let mut next_tool_index_to_schedule = 0_usize;
    let mut active_blocks = BTreeMap::<String, ActiveModelBlock>::new();
    let mut completed_blocks = BTreeSet::<String>::new();
    let mut streamed_tool_outputs = BTreeMap::new();
    let mut usage = TokenUsage::default();
    let execution_summary_streamed = false;
    let mut final_answer_started = false;
    let mut assistant_items = Vec::<StreamedAssistantText>::new();
    let mut scheduler = streaming_tool_execution.map(|config| {
        crate::tool_execution::StreamingToolScheduler::new(
            config.execution_mode,
            config.max_parallelism,
            config.execution_context,
            config.tool_registry,
            stream_tx.cloned(),
        )
    });

    enum StreamRoundInput {
        Model(Option<TalosResult<ModelBlockStreamEvent>>),
        Tool(Box<TalosResult<Option<crate::tool_execution::StreamingToolExecutionOutput>>>),
    }

    loop {
        let input = if scheduler
            .as_ref()
            .map(crate::tool_execution::StreamingToolScheduler::has_running)
            .unwrap_or(false)
        {
            let scheduler = scheduler
                .as_mut()
                .expect("scheduler must exist when it reports running tasks");
            tokio::select! {
                event = stream.next() => StreamRoundInput::Model(event),
                completed = scheduler.next_completed() => StreamRoundInput::Tool(Box::new(completed)),
            }
        } else {
            StreamRoundInput::Model(stream.next().await)
        };

        let Some(event) = (match input {
            StreamRoundInput::Tool(completed) => {
                if let Some(completed) = (*completed)? {
                    super::tool_batch::emit_tool_result_stream_event(stream_tx, &completed.output)
                        .await;
                    streamed_tool_outputs.insert(completed.stream_key.index, completed.output);
                }
                continue;
            }
            StreamRoundInput::Model(event) => event,
        }) else {
            break;
        };

        let mut stream_done = false;
        let event = event?;
        if let Some(observer) = &observation {
            observer.model_event(&event);
        }
        match event {
            ModelBlockStreamEvent::BlockStarted(started) => match started.kind {
                ModelBlockKind::Reasoning => {
                    ensure_not_after_final(final_answer_started, "reasoning block")?;
                    if active_blocks.contains_key(&started.model_item_id) {
                        return Err(provider_protocol_violation(format!(
                            "duplicate active model block {}",
                            started.model_item_id
                        )));
                    }
                    if completed_blocks.contains(&started.model_item_id) {
                        return Err(provider_protocol_violation(format!(
                            "model block restarted after completion {}",
                            started.model_item_id
                        )));
                    }
                    active_blocks.insert(started.model_item_id, ActiveModelBlock::Reasoning);
                }
                ModelBlockKind::AssistantText => {
                    let phase = resolve_assistant_text_phase(started.output_phase);
                    let model_item_id = started.model_item_id;
                    if active_blocks.contains_key(&model_item_id) {
                        return Err(provider_protocol_violation(format!(
                            "duplicate active model block {model_item_id}"
                        )));
                    }
                    if completed_blocks.contains(&model_item_id) {
                        return Err(provider_protocol_violation(format!(
                            "model block restarted after completion {model_item_id}"
                        )));
                    }
                    let item_key = KernelStreamItemKey {
                        round: Some(round),
                        local_id: model_item_id.clone(),
                    };

                    if matches!(phase, AssistantTextPhase::FinalAnswer) {
                        prepare_final_answer(
                            &model_item_id,
                            final_answer_started,
                            !pending_calls.is_empty(),
                            &mut active_blocks,
                            &mut completed_blocks,
                            &assistant_items,
                            stream_tx,
                        )
                        .await?;
                        final_answer_started = true;
                    } else if matches!(phase, AssistantTextPhase::Commentary) {
                        ensure_not_after_final(final_answer_started, "commentary assistant text")?;
                    } else {
                        ensure_not_after_final(final_answer_started, "unknown assistant text")?;
                    }

                    let index = assistant_items.len();
                    assistant_items.push(StreamedAssistantText {
                        item_key: item_key.clone(),
                        phase,
                        text: String::new(),
                    });
                    active_blocks.insert(model_item_id, ActiveModelBlock::AssistantText { index });
                    emit_stream_event(
                        stream_tx,
                        AgentKernelEventPayload::AssistantTextStarted(
                            AssistantTextStartedStreamData {
                                item_key,
                                phase,
                                round: Some(round),
                            },
                        ),
                    )
                    .await;
                }
                ModelBlockKind::ToolCall => {
                    ensure_not_after_final(final_answer_started, "tool call block")?;
                    if active_blocks.contains_key(&started.model_item_id) {
                        return Err(provider_protocol_violation(format!(
                            "duplicate active model block {}",
                            started.model_item_id
                        )));
                    }
                    if completed_blocks.contains(&started.model_item_id) {
                        return Err(provider_protocol_violation(format!(
                            "model block restarted after completion {}",
                            started.model_item_id
                        )));
                    }
                    let Some(tool_call) = started.tool_call else {
                        return Err(provider_protocol_violation(
                            "tool call model block started without tool metadata",
                        ));
                    };
                    let entry = pending_calls.entry(tool_call.index).or_default();
                    if tool_call.call_id.is_some() {
                        entry.id = tool_call.call_id;
                    }
                    if tool_call.tool_name.is_some() {
                        entry.name = tool_call.tool_name;
                    }
                    active_blocks.insert(
                        started.model_item_id,
                        ActiveModelBlock::ToolCall {
                            index: tool_call.index,
                        },
                    );
                }
                ModelBlockKind::ToolResult | ModelBlockKind::SystemNotice => {
                    ensure_not_after_final(final_answer_started, "non-final model block")?;
                }
            },
            ModelBlockStreamEvent::BlockDelta {
                model_item_id,
                delta,
            } => match delta {
                ModelBlockDelta::AssistantText { delta } => {
                    let Some(ActiveModelBlock::AssistantText { index }) =
                        active_blocks.get(&model_item_id)
                    else {
                        return Err(provider_protocol_violation(format!(
                            "assistant text delta received without active assistant block {model_item_id}"
                        )));
                    };
                    let item = &mut assistant_items[*index];
                    item.text.push_str(&delta);
                    emit_stream_event(
                        stream_tx,
                        AgentKernelEventPayload::AssistantTextDelta(AssistantTextDeltaStreamData {
                            item_key: item.item_key.clone(),
                            delta,
                        }),
                    )
                    .await;
                }
                ModelBlockDelta::ReasoningText { delta } => {
                    ensure_not_after_final(final_answer_started, "reasoning delta")?;
                    if !matches!(
                        active_blocks.get(&model_item_id),
                        Some(ActiveModelBlock::Reasoning)
                    ) {
                        return Err(provider_protocol_violation(format!(
                            "reasoning delta received without active reasoning block {model_item_id}"
                        )));
                    }
                    streamed_reasoning.push_str(&delta);
                    emit_stream_event(
                        stream_tx,
                        AgentKernelEventPayload::ThinkingDelta(ThinkingDeltaStreamData {
                            delta,
                            source: KernelThinkingSource::Provider,
                            stage: KernelThinkingStage::ModelReasoning,
                            round: Some(round),
                        }),
                    )
                    .await;
                }
                // Finalization has no executable tools. Avoid publishing a
                // partial tool lifecycle if a provider returns one anyway.
                ModelBlockDelta::ToolArguments { .. } | ModelBlockDelta::ToolProgress { .. }
                    if matches!(call_mode, KernelModelCallMode::Finalization) =>
                {
                    continue
                }
                ModelBlockDelta::ToolArguments { delta } => {
                    ensure_not_after_final(final_answer_started, "tool arguments delta")?;
                    let Some(ActiveModelBlock::ToolCall { index }) =
                        active_blocks.get(&model_item_id)
                    else {
                        return Err(provider_protocol_violation(format!(
                            "tool arguments delta received without active tool block {model_item_id}"
                        )));
                    };
                    let index = *index;
                    let entry = pending_calls.entry(index).or_default();
                    entry.arguments_buffer.push_str(&delta);
                    emit_stream_event(
                        stream_tx,
                        AgentKernelEventPayload::ToolArgsDelta(ToolArgsDeltaStreamData {
                            stream_key: ToolStreamKey { round, index },
                            call_id: entry.id.clone(),
                            tool_name: entry.name.clone(),
                            delta,
                        }),
                    )
                    .await;
                }
                ModelBlockDelta::ToolProgress { delta } => {
                    ensure_not_after_final(final_answer_started, "tool progress delta")?;
                    let Some(ActiveModelBlock::ToolCall { index }) =
                        active_blocks.get(&model_item_id)
                    else {
                        return Err(provider_protocol_violation(format!(
                            "tool progress delta received without active tool block {model_item_id}"
                        )));
                    };
                    let index = *index;
                    let entry = pending_calls.entry(index).or_default();
                    let call_id = normalized_tool_call_id(round, index, entry.id.clone());
                    entry.id = Some(call_id.clone());
                    let tool_name = required_tool_name(round, index, entry.name.clone())?;
                    emit_stream_event(
                        stream_tx,
                        AgentKernelEventPayload::ToolProgressDelta(ToolProgressDeltaStreamData {
                            stream_key: ToolStreamKey { round, index },
                            call_id,
                            tool_name,
                            message: delta,
                            progress_kind: ToolProgressKind::Status,
                        }),
                    )
                    .await;
                }
            },
            ModelBlockStreamEvent::AssistantTextPhase {
                model_item_id,
                phase,
            } => {
                let phase = resolve_assistant_text_phase(phase);
                let index = assistant_items
                    .iter()
                    .position(|item| item.item_key.local_id == model_item_id)
                    .ok_or_else(|| {
                        provider_protocol_violation("phase received for an unknown assistant block")
                    })?;
                if phase == AssistantTextPhase::Unknown
                    || assistant_items[index].phase != AssistantTextPhase::Unknown
                {
                    return Err(provider_protocol_violation(
                        "phase update must resolve a pending assistant block",
                    ));
                }
                if phase == AssistantTextPhase::FinalAnswer {
                    prepare_final_answer(
                        &model_item_id,
                        final_answer_started,
                        !pending_calls.is_empty(),
                        &mut active_blocks,
                        &mut completed_blocks,
                        &assistant_items,
                        stream_tx,
                    )
                    .await?;
                    final_answer_started = true;
                }
                let item = &mut assistant_items[index];
                item.phase = phase;
                emit_stream_event(
                    stream_tx,
                    AgentKernelEventPayload::AssistantTextCommitted(
                        AssistantTextCommittedStreamData {
                            item_key: item.item_key.clone(),
                            phase,
                        },
                    ),
                )
                .await;
            }
            ModelBlockStreamEvent::BlockCompleted(completed) => {
                let Some(active_block) = active_blocks.remove(&completed.model_item_id) else {
                    if completed_blocks.contains(&completed.model_item_id) {
                        continue;
                    }
                    return Err(provider_protocol_violation(format!(
                        "model block completed without active block {}",
                        completed.model_item_id
                    )));
                };
                completed_blocks.insert(completed.model_item_id);
                match active_block {
                    ActiveModelBlock::Reasoning => {}
                    ActiveModelBlock::AssistantText { index } => {
                        emit_stream_event(
                            stream_tx,
                            AgentKernelEventPayload::AssistantTextCompleted(
                                AssistantTextCompletedStreamData {
                                    item_key: assistant_items[index].item_key.clone(),
                                },
                            ),
                        )
                        .await;
                    }
                    ActiveModelBlock::ToolCall { index } => {
                        if matches!(call_mode, KernelModelCallMode::Finalization) {
                            pending_calls.remove(&index);
                            continue;
                        }
                        ensure_not_after_final(final_answer_started, "tool call completion")?;
                        let entry = pending_calls.entry(index).or_default();
                        let arguments = if entry.arguments_buffer.trim().is_empty() {
                            serde_json::json!({})
                        } else {
                            serde_json::from_str::<Value>(&entry.arguments_buffer)
                                .unwrap_or_else(|_| Value::String(entry.arguments_buffer.clone()))
                        };
                        let stable_call_id =
                            normalized_tool_call_id(round, index, entry.id.clone());
                        let tool_name = required_tool_name(round, index, entry.name.clone())?;
                        entry.id = Some(stable_call_id.clone());
                        entry.final_arguments = Some(arguments.clone());
                        emit_stream_event(
                            stream_tx,
                            AgentKernelEventPayload::ToolCallStart(ToolCallStartStreamData {
                                index,
                                call_id: stable_call_id,
                                tool_name,
                                arguments: arguments.clone(),
                                round,
                            }),
                        )
                        .await;
                    }
                }
            }
            ModelBlockStreamEvent::ReasoningCompleted { output } => {
                if completed_reasoning.replace(output).is_some() {
                    return Err(provider_protocol_violation(
                        "provider emitted multiple completed reasoning outputs",
                    ));
                }
            }
            ModelBlockStreamEvent::Done {
                finish_reason: final_reason,
                usage: final_usage,
            } => {
                if !active_blocks.is_empty() {
                    let active_ids = active_blocks.keys().cloned().collect::<Vec<_>>().join(", ");
                    return Err(provider_protocol_violation(format!(
                        "provider stream completed with active model blocks: {active_ids}"
                    )));
                }
                finish_reason = final_reason;
                if let Some(final_usage) = final_usage {
                    usage = TokenUsage::from(&final_usage);
                }
                stream_done = true;
            }
        }

        if let Some(scheduler) = scheduler.as_mut() {
            while let Some(entry) = pending_calls.get(&next_tool_index_to_schedule) {
                let Some(arguments) = entry.final_arguments.clone() else {
                    break;
                };
                let call_id =
                    normalized_tool_call_id(round, next_tool_index_to_schedule, entry.id.clone());
                let tool_name =
                    required_tool_name(round, next_tool_index_to_schedule, entry.name.clone())?;
                scheduler
                    .push_call(
                        ToolStreamKey {
                            round,
                            index: next_tool_index_to_schedule,
                        },
                        ToolExecutionInput {
                            call_id,
                            tool_name,
                            arguments,
                        },
                    )
                    .await?;
                next_tool_index_to_schedule += 1;
            }
            for completed in scheduler.drain_completed().await? {
                super::tool_batch::emit_tool_result_stream_event(stream_tx, &completed.output)
                    .await;
                streamed_tool_outputs.insert(completed.stream_key.index, completed.output);
            }
        }

        if stream_done {
            break;
        }
    }

    if let Some(scheduler) = scheduler.as_mut() {
        loop {
            for completed in scheduler.drain_completed().await? {
                super::tool_batch::emit_tool_result_stream_event(stream_tx, &completed.output)
                    .await;
                streamed_tool_outputs.insert(completed.stream_key.index, completed.output);
            }
            let Some(completed) = scheduler.next_completed().await? else {
                break;
            };
            super::tool_batch::emit_tool_result_stream_event(stream_tx, &completed.output).await;
            streamed_tool_outputs.insert(completed.stream_key.index, completed.output);
        }
    }

    if finish_reason.is_none() {
        return Err(TalosError::internal(
            "LLM stream ended before a terminal provider event",
        ));
    }

    let tool_calls = finalize_tool_calls(round, pending_calls)?;
    let reasoning = match completed_reasoning {
        Some(output) => {
            if output.display_text() != streamed_reasoning {
                return Err(provider_protocol_violation(
                    "completed reasoning output does not match streamed reasoning text",
                ));
            }
            output
        }
        None if streamed_reasoning.is_empty() => ReasoningOutput::default(),
        None => {
            return Err(provider_protocol_violation(
                "reasoning deltas completed without provider continuation output",
            ));
        }
    };
    let fallback_phase = if tool_calls.is_empty() {
        AssistantTextPhase::FinalAnswer
    } else {
        AssistantTextPhase::Commentary
    };
    for item in assistant_items
        .iter_mut()
        .filter(|item| item.phase == AssistantTextPhase::Unknown)
    {
        item.phase = fallback_phase;
        emit_stream_event(
            stream_tx,
            AgentKernelEventPayload::AssistantTextCommitted(AssistantTextCommittedStreamData {
                item_key: item.item_key.clone(),
                phase: fallback_phase,
            }),
        )
        .await;
    }
    let assistant_text_streamed = !assistant_items.is_empty();
    let final_answer_streamed = assistant_items
        .iter()
        .any(|item| item.phase == AssistantTextPhase::FinalAnswer && !item.text.trim().is_empty());
    let content = assistant_items
        .into_iter()
        .filter(|item| !tool_calls.is_empty() || item.phase == AssistantTextPhase::FinalAnswer)
        .map(|item| item.text)
        .collect::<String>();

    Ok(StreamRound {
        content,
        reasoning,
        tool_calls,
        streamed_tool_outputs: streamed_tool_outputs.into_values().collect(),
        finish_reason,
        usage,
        assistant_text_streamed,
        final_answer_streamed,
        execution_summary_streamed,
    })
}

pub async fn execute_general_turn_step(
    step: GeneralTurnStepRequest,
    llm_provider: Arc<dyn LlmProvider>,
) -> TalosResult<GeneralTurnStepResult> {
    let round = step.round;
    let call_mode = step.call_mode;
    let stream_tx = step.stream_tx.clone();
    let streaming_tool_execution = step.streaming_tool_execution.clone();
    let pre_final_execution_summary = step.pre_final_execution_summary.clone();
    let recorder = step.trajectory.clone();
    let request = llm_provider.bind_request(step.into_chat_request())?;
    let mut observation =
        crate::trajectory::ModelObservationGuard::new(recorder.as_ref().and_then(|r| {
            r.start_model(
                match call_mode {
                    KernelModelCallMode::WorkingLoop => {
                        crate::trajectory::KernelObservedPurpose::Working
                    }
                    KernelModelCallMode::Finalization => {
                        crate::trajectory::KernelObservedPurpose::FinalAnswer
                    }
                },
                llm_provider.name(),
                &request,
            )
        }));
    let result = if stream_tx.is_some() {
        stream_round(
            llm_provider,
            request,
            round,
            call_mode,
            pre_final_execution_summary,
            stream_tx.as_ref(),
            streaming_tool_execution,
            observation.observer(),
        )
        .await
    } else {
        let result = llm_provider.chat_with_tools(request).await;
        match result {
            Ok(response) => {
                if let Some(observer) = observation.observer() {
                    observer.response(&response);
                }
                Ok(StreamRound {
                    tool_calls: match call_mode {
                        KernelModelCallMode::WorkingLoop => response.get_tool_calls().to_vec(),
                        KernelModelCallMode::Finalization => Vec::new(),
                    },
                    content: response.content,
                    reasoning: response.reasoning,
                    finish_reason: response.finish_reason,
                    usage: TokenUsage::from(&response.usage),
                    ..Default::default()
                })
            }
            Err(error) => Err(error),
        }
    };
    if let (Some(observer), Ok(output)) = (observation.observer(), &result) {
        observer.tool_calls(&output.tool_calls);
    }
    observation.finish(result.as_ref().err());
    let round_response = result?;

    let mut output_items = Vec::new();
    let reasoning_text = round_response.reasoning.display_text();
    if !reasoning_text.trim().is_empty() {
        let reasoning_text = reasoning_text.trim().to_string();
        output_items.push(KernelRunItem::Reasoning {
            text: reasoning_text,
        });
    }

    for call in &round_response.tool_calls {
        output_items.push(KernelRunItem::ToolCall {
            call_id: call.id.clone(),
            name: call.name.clone(),
            arguments: call.arguments.clone().into(),
        });
    }

    let disposition = if round_response.tool_calls.is_empty() {
        GeneralTurnStepDisposition::FinalResponse
    } else {
        GeneralTurnStepDisposition::ContinueWithTools
    };
    let final_answer_streamed = if round_response.assistant_text_streamed {
        round_response.final_answer_streamed
    } else {
        emit_assistant_text_for_step(
            stream_tx.as_ref(),
            round,
            &round_response.content,
            disposition,
        )
        .await
            && matches!(disposition, GeneralTurnStepDisposition::FinalResponse)
    };
    let model_finish_reason = ModelFinishReason::from_provider(
        round_response.finish_reason.as_deref(),
        !round_response.tool_calls.is_empty(),
    );

    Ok(GeneralTurnStepResult {
        text: round_response.content,
        reasoning: round_response.reasoning,
        tool_calls: round_response.tool_calls,
        streamed_tool_outputs: round_response.streamed_tool_outputs,
        model_finish_reason,
        output_items,
        usage: round_response.usage,
        final_answer_streamed,
        execution_summary_streamed: round_response.execution_summary_streamed,
        disposition,
    })
}

pub fn apply_general_turn_step(state: &mut GeneralTurnLoopState, step: &GeneralTurnStepResult) {
    // A steer can follow an already streamed answer in the same Turn.
    state.final_answer_streamed = step.final_answer_streamed;
    state.execution_summary_streamed =
        state.execution_summary_streamed || step.execution_summary_streamed;
    state.context.last_model_usage = step.usage.clone();
    state.context.usage.accumulate(&step.usage);
    state.output_items.extend(step.output_items.clone());
    if !step.tool_calls.is_empty() {
        let mut replay_calls = step.tool_calls.clone();
        for call in &mut replay_calls {
            if let (Value::String(arguments), Some(raw)) = (&call.arguments, &call.arguments_text) {
                if arguments == raw && serde_json::from_str::<Value>(raw).is_err() {
                    // Only the new context entry needs a parseable object.
                    // Execution and canonical observations retain the invalid input.
                    call.arguments = serde_json::json!({});
                }
            }
        }
        let mut message = ChatMessage::assistant_with_tool_calls(step.text.clone(), replay_calls)
            .with_input_origin(RUNTIME_ORIGIN);
        if let Some(continuation) = step.reasoning.continuation.clone() {
            message = message.with_reasoning_continuation(continuation);
        }
        state.context.entries.push(message.into());
    }
    state.context.tool_call_count += step.tool_calls.len();
}
