use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MessageGroup {
    start: usize,
    end: usize,
    complete_tool_exchange: bool,
    unresolved_tool_linkage: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct WorkingContextTrimReport {
    pub(super) pre_tokens: usize,
    pub(super) post_tokens: usize,
    pub(super) input_messages: usize,
    pub(super) trimmed_messages: usize,
    pub(super) preserved_recent_exchanges: usize,
}

/// Reject a smaller window before replaying a side effect. Count only the
/// base prompt, open exchange and latest retained input. Older exchanges
/// may be trimmed after the batch closes. Deferred files remain unresolved.
pub(super) fn check_resume_budget(
    prepared: &PreparedGeneralTurn,
    context: &TurnContext,
    pending: &PendingUserActionRequest,
) -> TalosResult<()> {
    let window = &prepared.prompt_diagnostics.window_usage;
    if !window.window_resolved || window.effective_prompt_budget == 0 {
        return Ok(());
    }
    let mut required =
        estimate_messages_tokens(&prepared.messages).saturating_add(prepared.attachment_tokens);
    for message in context.messages().rev() {
        // Tool images can still be elided by the normal attachment limits.
        required = required.saturating_add(estimate_message_text_tokens(message));
        if message.role != talos_llm_provider::Role::Tool {
            break;
        }
    }
    if pending.deferred_inputs.is_empty() {
        let latest = context.entries.iter().rev().find_map(|entry| match entry {
            Entry::User {
                message: Some(message),
                tokens,
                ..
            } => Some(estimate_message_tokens(message).saturating_add(*tokens)),
            _ => None,
        });
        required = required.saturating_add(latest.unwrap_or_default());
    } else {
        for input in &pending.deferred_inputs {
            required = required.saturating_add(estimate_message_text_tokens(&ChatMessage::user(
                input.text.clone(),
            )));
        }
    }
    if required > window.effective_prompt_budget {
        return Err(TalosError::new(
            talos_error::ErrorCode::ContextWindowExceeded,
            "The required Turn context no longer fits the model window",
        ));
    }
    Ok(())
}

/// Keeps the active run working context within the model prompt budget before provider calls.
///
/// This guard owns only in-memory loop messages. It must not mutate completed session history,
/// MemoryStore summaries, or public run artifacts.
pub(crate) async fn enforce_working_context_budget(
    prepared: &PreparedGeneralTurn,
    state: &mut GeneralTurnLoopState,
    kernel_config: &AgentKernelConfig,
    instruction: Option<&ChatMessage>,
    mut deferred: Option<&mut Vec<crate::ContextCompactionStreamData>>,
) -> TalosResult<()> {
    let window_usage = &prepared.prompt_diagnostics.window_usage;
    if !window_usage.window_resolved || window_usage.effective_prompt_budget == 0 {
        return Ok(());
    }

    let instruction_tokens = instruction.map_or(0, estimate_message_tokens);
    let pre_tokens = estimate_working_context_tokens(prepared, state, kernel_config)
        .saturating_add(instruction_tokens);
    if pre_tokens <= window_usage.effective_prompt_budget {
        return Ok(());
    }

    if let Some(source) = &prepared.inputs {
        source.set_compacting(true).await;
    }
    emit_working_context_compaction(
        prepared,
        deferred.as_deref_mut(),
        talos_types::talos::ContextCompactionStage::Trimming,
        None,
        Some(build_working_context_metrics(
            pre_tokens,
            pre_tokens,
            state.context.messages().count(),
            0,
            0,
        )),
        "Working context exceeded the effective prompt budget; trimming older loop messages.",
    )
    .await;

    let report = trim_working_context_to_budget(
        prepared,
        state,
        pre_tokens,
        kernel_config,
        instruction_tokens,
    );
    if let Some(source) = &prepared.inputs {
        source.set_compacting(false).await;
    }
    let report = report?;
    let outcome = if report.post_tokens <= window_usage.effective_prompt_budget {
        talos_types::talos::ContextCompactionOutcome::TrimmedFallbackApplied
    } else {
        talos_types::talos::ContextCompactionOutcome::FailedContextStillTooLarge
    };
    let stage = if report.post_tokens <= window_usage.effective_prompt_budget {
        talos_types::talos::ContextCompactionStage::Completed
    } else {
        talos_types::talos::ContextCompactionStage::Failed
    };
    emit_working_context_compaction(
        prepared,
        deferred,
        stage,
        Some(outcome),
        Some(build_working_context_metrics(
            report.pre_tokens,
            report.post_tokens,
            report.input_messages,
            report.trimmed_messages,
            report.preserved_recent_exchanges,
        )),
        "Working context budget maintenance finished.",
    )
    .await;

    if report.post_tokens > window_usage.effective_prompt_budget {
        return Err(TalosError::new(talos_error::ErrorCode::ContextWindowExceeded, format!(
            "working context budget remains exhausted before model request: estimated_tokens={}, effective_prompt_budget={}",
            report.post_tokens, window_usage.effective_prompt_budget
        )));
    }

    Ok(())
}

pub(super) fn trim_working_context_to_budget(
    prepared: &PreparedGeneralTurn,
    state: &mut GeneralTurnLoopState,
    pre_tokens: usize,
    kernel_config: &AgentKernelConfig,
    instruction_tokens: usize,
) -> TalosResult<WorkingContextTrimReport> {
    let effective_prompt_budget = prepared
        .prompt_diagnostics
        .window_usage
        .effective_prompt_budget;
    let preserve_recent_exchanges = kernel_config.compaction.tool_output_keep_last.max(1);
    let input_messages = state.context.messages().count();
    let mut current_tokens = pre_tokens;
    let mut preserved_recent_exchanges = 0;

    loop {
        if current_tokens <= effective_prompt_budget {
            return Ok(WorkingContextTrimReport {
                pre_tokens,
                post_tokens: current_tokens,
                input_messages,
                trimmed_messages: input_messages.saturating_sub(state.context.messages().count()),
                preserved_recent_exchanges,
            });
        }

        let messages: Vec<_> = state.context.messages().collect();
        let groups = group_working_messages(&messages);
        // Keep trailing live inputs together with the answer they steer, even
        // during the budget pass before the pending inputs are appended.
        let protected_start = messages
            .iter()
            .rposition(|message| message.role != talos_llm_provider::Role::User)
            .map_or(0, |index| {
                let message = messages[index];
                if message.role == talos_llm_provider::Role::Assistant
                    && message.input_origin == Some(RUNTIME_ORIGIN)
                    && message.tool_calls.is_none()
                {
                    index
                } else {
                    index + 1
                }
            });
        let Some(group_index) = find_removable_group(
            &groups,
            preserve_recent_exchanges,
            protected_start,
            messages
                .iter()
                .rposition(|message| message.role == talos_llm_provider::Role::User),
        ) else {
            return Ok(WorkingContextTrimReport {
                pre_tokens,
                post_tokens: current_tokens,
                input_messages,
                trimmed_messages: input_messages.saturating_sub(state.context.messages().count()),
                preserved_recent_exchanges,
            });
        };
        preserved_recent_exchanges =
            count_preserved_recent_exchanges(&groups, preserve_recent_exchanges);
        let group = groups[group_index];
        let mut candidates = Vec::new();
        for message in messages[group.start..group.end]
            .iter()
            .filter(|message| matches!(message.name.as_deref(), Some("MemoryGet" | "memory_get")))
        {
            let value =
                serde_json::from_str::<serde_json::Value>(&message.content).map_err(|error| {
                    TalosError::internal_with_source(
                        "parse trimmed MemoryGet tool result; technical details were withheld.",
                        error,
                    )
                })?;
            if value.get("ok").and_then(serde_json::Value::as_bool) == Some(false) {
                continue;
            }
            let item = serde_json::from_value::<talos_types::talos::TalosContentItem>(value)
                .map_err(|error| {
                    TalosError::internal_with_source(
                        "parse trimmed MemoryGet tool result; technical details were withheld.",
                        error,
                    )
                })?;
            let talos_types::talos::TalosContentItem::Json { value } = item else {
                return Err(TalosError::internal(
                    "trimmed MemoryGet tool result is not structured JSON",
                ));
            };
            candidates.extend(super::tool_batch::parse_retrieved_memory_items(
                "memory_get",
                value.as_inner(),
            )?);
        }
        state.context.trim(group.start..group.end);
        let now = Utc::now().timestamp();
        state
            .context
            .retrieved_memories
            .retain(|memory| memory.source.is_active_at(now));
        candidates.retain(|memory| memory.source.is_active_at(now));
        let retrieved = super::tool_batch::take_new_retrieved_memories(
            &state.context.retrieved_memories,
            &candidates,
            kernel_config.compaction.retrieved_memories_keep,
        );
        state.context.retrieved_memories.extend(retrieved);
        current_tokens = estimate_working_context_tokens(prepared, state, kernel_config)
            .saturating_add(instruction_tokens);
    }
}

fn group_working_messages(messages: &[&ChatMessage]) -> Vec<MessageGroup> {
    let mut groups = Vec::new();
    let mut index = 0;
    while index < messages.len() {
        let message = &messages[index];
        if message.role == talos_llm_provider::Role::Assistant {
            let call_ids = message
                .tool_calls
                .as_ref()
                .map(|calls| {
                    calls
                        .iter()
                        .map(|call| call.id.as_str())
                        .collect::<std::collections::HashSet<_>>()
                })
                .unwrap_or_default();
            if !call_ids.is_empty() {
                let mut end = index + 1;
                let mut matched_results = std::collections::HashSet::new();
                while end < messages.len()
                    && messages[end].role == talos_llm_provider::Role::Tool
                    && messages[end]
                        .tool_call_id
                        .as_deref()
                        .is_some_and(|id| call_ids.contains(id))
                {
                    if let Some(id) = messages[end].tool_call_id.as_deref() {
                        matched_results.insert(id);
                    }
                    end += 1;
                }
                groups.push(MessageGroup {
                    start: index,
                    end,
                    complete_tool_exchange: matched_results.len() == call_ids.len(),
                    unresolved_tool_linkage: matched_results.len() != call_ids.len(),
                });
                index = end;
                continue;
            }
        }

        groups.push(MessageGroup {
            start: index,
            end: index + 1,
            complete_tool_exchange: false,
            unresolved_tool_linkage: message.role == talos_llm_provider::Role::Tool,
        });
        index += 1;
    }
    groups
}

fn find_removable_group(
    groups: &[MessageGroup],
    preserve_recent_exchanges: usize,
    protected_start: usize,
    latest_input: Option<usize>,
) -> Option<usize> {
    if groups.len() <= 1 {
        return None;
    }
    let preserved_exchange_indexes =
        recent_complete_exchange_indexes(groups, preserve_recent_exchanges);
    groups.iter().enumerate().find_map(|(index, group)| {
        if group.end > protected_start
            || latest_input == Some(group.start)
            || group.unresolved_tool_linkage
            || preserved_exchange_indexes.contains(&index)
        {
            None
        } else {
            Some(index)
        }
    })
}

fn recent_complete_exchange_indexes(
    groups: &[MessageGroup],
    preserve_recent_exchanges: usize,
) -> std::collections::HashSet<usize> {
    groups
        .iter()
        .enumerate()
        .rev()
        .filter_map(|(index, group)| group.complete_tool_exchange.then_some(index))
        .take(preserve_recent_exchanges)
        .collect()
}

fn count_preserved_recent_exchanges(
    groups: &[MessageGroup],
    preserve_recent_exchanges: usize,
) -> usize {
    recent_complete_exchange_indexes(groups, preserve_recent_exchanges).len()
}

pub(super) fn estimate_messages_tokens(messages: &[ChatMessage]) -> usize {
    messages.iter().map(estimate_message_tokens).sum()
}

pub(super) fn estimate_working_context_tokens(
    prepared: &PreparedGeneralTurn,
    state: &GeneralTurnLoopState,
    kernel_config: &AgentKernelConfig,
) -> usize {
    let retrieved = talos_prompt::render_retrieved_memories(
        &state.context.retrieved_memories,
        kernel_config.compaction.retrieved_memories_keep,
        kernel_config.compaction.retrieved_memory_max_chars,
    );
    let message_tokens = prepared
        .messages
        .iter()
        .chain(state.context.messages())
        .chain(&retrieved)
        .map(estimate_message_tokens)
        .sum();
    prepared
        .attachment_tokens
        .saturating_add(state.context.attachment_tokens())
        .saturating_add(message_tokens)
}

fn estimate_message_text_tokens(message: &ChatMessage) -> usize {
    let mut chars = message.content.chars().count()
        + format!("{:?}", message.role).chars().count()
        + message.name.as_deref().map(str::len).unwrap_or_default()
        + message
            .tool_call_id
            .as_deref()
            .map(str::len)
            .unwrap_or_default();
    if let Some(calls) = message.tool_calls.as_ref() {
        chars += calls
            .iter()
            .map(|call| {
                call.id.len() + call.name.len() + call.arguments.to_string().chars().count()
            })
            .sum::<usize>();
    }
    if chars == 0 {
        0
    } else {
        chars.div_ceil(4) + 4
    }
}

fn estimate_message_tokens(message: &ChatMessage) -> usize {
    let image_tokens = if message.role == talos_llm_provider::Role::Tool {
        message
            .image_file_ids
            .len()
            .saturating_mul(talos_llm_provider::MAX_ATTACHMENT_TOKENS)
    } else {
        0
    };
    image_tokens.saturating_add(estimate_message_text_tokens(message))
}

fn build_working_context_metrics(
    pre_tokens: usize,
    post_tokens: usize,
    input_messages: usize,
    trimmed_messages: usize,
    preserved_recent_exchanges: usize,
) -> talos_types::talos::ContextCompactionMetrics {
    talos_types::talos::ContextCompactionMetrics {
        pre_compaction_total_tokens: saturating_u32(pre_tokens),
        post_compaction_total_tokens: saturating_u32(post_tokens),
        trimmed_context_unit_count: saturating_u32(trimmed_messages),
        working_context_input_messages: Some(saturating_u32(input_messages)),
        working_context_compacted_messages: Some(saturating_u32(trimmed_messages)),
        working_context_preserved_recent_exchanges: Some(saturating_u32(
            preserved_recent_exchanges,
        )),
        ..Default::default()
    }
}

async fn emit_working_context_compaction(
    prepared: &PreparedGeneralTurn,
    deferred: Option<&mut Vec<crate::ContextCompactionStreamData>>,
    stage: talos_types::talos::ContextCompactionStage,
    outcome: Option<talos_types::talos::ContextCompactionOutcome>,
    metrics: Option<talos_types::talos::ContextCompactionMetrics>,
    message: impl Into<String>,
) {
    let data = crate::ContextCompactionStreamData {
        trigger: talos_types::talos::ContextCompactionTrigger::WorkingContextExceeded,
        stage,
        outcome,
        metrics,
        message: Some(message.into()),
    };
    if let Some(notices) = deferred {
        notices.push(data);
    } else {
        emit_stream_event(
            prepared.stream_tx.as_ref(),
            AgentKernelEventPayload::ContextCompaction(data),
        )
        .await;
    }
}

fn saturating_u32(value: usize) -> u32 {
    value.min(u32::MAX as usize) as u32
}
