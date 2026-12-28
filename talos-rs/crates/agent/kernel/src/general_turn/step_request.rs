use super::*;
use talos_llm_provider::{MessageInputKind, MessageInputOrigin, MessageInputSource, Role};

pub fn build_general_turn_step_request(
    prepared: &PreparedGeneralTurn,
    state: &GeneralTurnLoopState,
    tool_definitions: Vec<ToolDefinition>,
    parallel_tool_calls: bool,
    retrieved_memory_max_items: usize,
    retrieved_memory_max_chars: usize,
) -> GeneralTurnStepRequest {
    let mut messages = model_messages(
        prepared,
        state,
        retrieved_memory_max_items,
        retrieved_memory_max_chars,
    );

    // Give a long tool-driven turn another chance to report meaningful progress.
    if state.started_at.elapsed().as_millis() + u128::from(state.context.elapsed_duration_ms)
        >= 30_000
        && state
            .context
            .messages()
            .next_back()
            .is_some_and(|message| message.role == Role::Tool)
        && !state
            .context
            .messages()
            .any(|message| message.role == Role::Assistant && !message.content.trim().is_empty())
    {
        messages.push(
            ChatMessage::user("If more tool calls are needed, first send one brief user-visible progress update in the user's language. Summarize a verified finding or explain what changed in the investigation using the tool results. Then continue with the next tool call in the same reply. If the investigation is complete, give the final answer.")
                .with_input_origin(MessageInputOrigin {
                    kind: MessageInputKind::Context,
                    source: MessageInputSource::Runtime,
                }),
        );
        let window = &prepared.prompt_diagnostics.window_usage;
        if window.window_resolved
            && window.effective_prompt_budget > 0
            && super::working_context::estimate_messages_tokens(&messages)
                .saturating_add(prepared.attachment_tokens)
                .saturating_add(state.context.attachment_tokens())
                > window.effective_prompt_budget
        {
            messages.pop();
        }
    }

    GeneralTurnStepRequest {
        trajectory: prepared.trajectory.clone(),
        round: state.context.round,
        call_mode: KernelModelCallMode::WorkingLoop,
        model: prepared.selected_model.clone(),
        max_tokens: prepared.max_output_tokens,
        messages,
        tool_definitions,
        parallel_tool_calls,
        reasoning_effort: prepared.reasoning_effort,
        speed: prepared.speed,
        pre_final_execution_summary: None,
        stream_tx: prepared.stream_tx.clone(),
        streaming_tool_execution: None,
    }
}

// Only change the model projection. Keep each call/result pair and the original loop history.
fn filter_expired_memory(message: &mut ChatMessage, now: i64) {
    let search = match message.name.as_deref() {
        Some("MemoryGet" | "memory_get") => false,
        Some("MemorySearch" | "memory_search") => true,
        _ => return,
    };
    let Ok(TalosContentItem::Json { value }) = serde_json::from_str(&message.content) else {
        return;
    };
    let output = if search {
        let Ok(mut hits) =
            serde_json::from_value::<talos_types::MemorySearchResponse>(value.into_inner())
        else {
            return;
        };
        let before = hits.data.len();
        hits.data.retain(|hit| hit.source.is_active_at(now));
        if hits.data.len() == before {
            return;
        }
        talos_tools::ToolOutputPayload::success_structured(serde_json::json!(hits))
    } else {
        let Ok(result) = serde_json::from_value::<MemoryGetResponse>(value.into_inner()) else {
            return;
        };
        if result.memory.source.is_active_at(now) {
            return;
        }
        talos_tools::ToolOutputPayload::success_text("This memory has expired.")
    };
    // The original summary may itself contain a preview of the expired content.
    let payload = talos_tools::output_budget::model_payload_from_envelope(&output.envelope());
    message.content = talos_tools::output_budget::bounded_json(payload, message.content.len());
}

pub(super) fn model_messages(
    prepared: &PreparedGeneralTurn,
    state: &GeneralTurnLoopState,
    retrieved_memory_max_items: usize,
    retrieved_memory_max_chars: usize,
) -> Vec<ChatMessage> {
    let mut messages = prepared.messages.clone();
    messages.extend(state.context.messages().cloned());
    // A tool result can expire between model rounds without triggering context trimming.
    let now = Utc::now().timestamp();
    for message in &mut messages {
        if message.role == Role::Tool {
            filter_expired_memory(message, now);
        }
    }
    if let Some(retrieved) = talos_prompt::render_retrieved_memories(
        &state.context.retrieved_memories,
        retrieved_memory_max_items,
        retrieved_memory_max_chars,
    ) {
        messages.push(retrieved);
    }

    messages
}
