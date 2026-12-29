use super::{drive_sse_json_stream, SseJsonControl, SseJsonInput};
use crate::{
    http::ModelHttpResponse, ChatMessage, ChatRequest, ChatResponse, ChatStream,
    ModelBlockCompleted, ModelBlockDelta, ModelBlockKind, ModelBlockStarted, ModelBlockStream,
    ModelBlockStreamEvent, ModelOutputPhase, ModelToolCallStart, ReasoningContinuation,
    ReasoningOutput, Role, ToolChoice, Usage,
};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::collections::HashMap;
use talos_error::{ErrorCode, TalosError, TalosResult};

mod content;
mod reasoning;
mod tool_definitions;
mod types;

#[cfg(test)]
#[path = "chat/chat_tests.rs"]
mod tests;

pub use content::{content_text, tool_calls};
pub use reasoning::{reasoning_delta, reasoning_effort};
use reasoning::{reasoning_fields, response_reasoning};
pub use tool_definitions::tools;
pub use types::*;

#[derive(Debug, Default)]
struct ChoiceBlockProgress {
    started: bool,
    segment: usize,
}

#[derive(Debug, Default)]
struct ModelBlockState {
    choices: HashMap<(ChoiceBlockKind, usize), ChoiceBlockProgress>,
    tool_started: HashMap<usize, bool>,
    reasoning_text: String,
    reasoning_details: Vec<ChatCompletionReasoningDetail>,
    reasoning_completed: bool,
}

#[derive(Debug, Default)]
struct ModelToolAcc {
    id: Option<String>,
    name: Option<String>,
    arguments: String,
    emitted_arguments_len: usize,
}

/// Normalize leading plain instructions for compatible Chat templates without changing history boundaries.
pub fn merge_initial_system_messages(encoded: &mut ChatCompletionRequest) {
    // Compatible Chat templates commonly accept only one initial system message.
    let count = encoded
        .messages
        .iter()
        .take_while(|message| {
            message.role == "system"
                && message.name.is_none()
                && matches!(message.content, Some(ChatCompletionMessageContent::Text(_)))
        })
        .count();
    if count > 1 {
        let additional = encoded.messages.drain(1..count).collect::<Vec<_>>();
        if let Some(ChatCompletionMessageContent::Text(first)) = &mut encoded.messages[0].content {
            for message in additional {
                if let Some(ChatCompletionMessageContent::Text(text)) = message.content {
                    first.push_str("\n\n");
                    first.push_str(&text);
                }
            }
        }
    }
}

pub fn request(
    chat_request: ChatRequest,
    stream: bool,
    options: ChatCompletionRequestOptions,
) -> TalosResult<ChatCompletionRequest> {
    Ok(ChatCompletionRequest {
        model: chat_request.model,
        messages: messages(
            chat_request.messages,
            options.cache_control,
            options.reasoning_continuation,
        )?,
        temperature: chat_request.temperature,
        max_tokens: chat_request.max_tokens,
        max_completion_tokens: None,
        top_p: chat_request.top_p,
        stop: chat_request.stop,
        tools: tools(chat_request.tools),
        tool_choice: tool_choice(chat_request.tool_choice),
        parallel_tool_calls: chat_request.parallel_tool_calls,
        reasoning: options.reasoning,
        reasoning_effort: options.reasoning_effort,
        thinking: options.thinking,
        enable_thinking: options.enable_thinking,
        thinking_budget: options.thinking_budget,
        stream: Some(stream),
        stream_options: if stream {
            Some(ChatCompletionStreamOptions {
                include_usage: true,
            })
        } else {
            None
        },
    })
}

pub fn messages(
    chat_messages: Vec<ChatMessage>,
    cache_control: bool,
    reasoning_continuation: ChatReasoningContinuationFormat,
) -> TalosResult<Vec<ChatCompletionMessage>> {
    chat_messages
        .into_iter()
        .map(|message| {
            message.validate_attachments()?;
            let role = match message.role {
                Role::System => "system",
                Role::User => "user",
                Role::Assistant => "assistant",
                Role::Tool => "tool",
            }
            .to_string();

            let tool_calls = message.tool_calls.map(|calls| {
                calls
                    .into_iter()
                    .map(|call| ChatCompletionToolCall {
                        id: call.id,
                        r#type: "function".to_string(),
                        function: ChatCompletionFunctionCall {
                            name: call.name,
                            arguments: call.arguments.to_string(),
                        },
                    })
                    .collect()
            });

            let content = content::message_content(
                message.content,
                message.cache_control,
                message.attachments,
                cache_control,
            );

            let (reasoning, reasoning_content, reasoning_details) =
                reasoning_fields(message.reasoning_continuation, reasoning_continuation)?;

            Ok(ChatCompletionMessage {
                role,
                content,
                name: message.name,
                tool_call_id: message.tool_call_id,
                tool_calls,
                reasoning,
                reasoning_content,
                reasoning_details,
            })
        })
        .collect()
}

pub fn tool_choice(choice: Option<ToolChoice>) -> Option<ChatCompletionToolChoice> {
    match choice {
        Some(ToolChoice::Auto) => Some(ChatCompletionToolChoice::Simple("auto".to_string())),
        Some(ToolChoice::Required) => {
            Some(ChatCompletionToolChoice::Simple("required".to_string()))
        }
        Some(ToolChoice::None) => Some(ChatCompletionToolChoice::Simple("none".to_string())),
        Some(ToolChoice::Named { name }) => Some(ChatCompletionToolChoice::Named {
            r#type: "function".to_string(),
            function: ChatCompletionToolChoiceFunction { name },
        }),
        None => None,
    }
}

pub fn usage(usage: ChatCompletionUsage) -> TalosResult<Usage> {
    let prompt_details = usage.prompt_tokens_details.as_ref();
    Ok(Usage {
        prompt_tokens: usage.prompt_tokens,
        completion_tokens: usage.completion_tokens,
        reasoning_tokens: None,
        total_tokens: usage.total_tokens,
        cache_creation_input_tokens: prompt_details.and_then(|details| details.cache_write_tokens),
        cache_read_input_tokens: prompt_details.and_then(|details| details.cached_tokens),
    })
}

pub fn chat_response(
    response: ChatCompletionResponse,
    provider_name: &str,
) -> TalosResult<ChatResponse> {
    chat_response_with_usage(response, provider_name, usage)
}

/// Maps a Chat response whose usage object is defined by the calling provider.
pub fn chat_response_with_usage<U>(
    response: ChatCompletionResponse<U>,
    provider_name: &str,
    map_usage: fn(U) -> TalosResult<Usage>,
) -> TalosResult<ChatResponse> {
    let choice = response.choices.into_iter().next().ok_or_else(|| {
        TalosError::internal("No choices in response.")
            .context(format!("No choices in {provider_name} response"))
    })?;

    let reasoning = response_reasoning(&choice.message);
    Ok(ChatResponse {
        content: content_text(choice.message.content, provider_name)?,
        reasoning,
        model: response.model,
        usage: response
            .usage
            .map(map_usage)
            .transpose()?
            .unwrap_or_default(),
        finish_reason: choice.finish_reason,
        tool_calls: tool_calls(choice.message.tool_calls),
    })
}

fn reasoning_detail_display(detail: &ChatCompletionReasoningDetail) -> Option<String> {
    match detail {
        ChatCompletionReasoningDetail::Text { text, .. } => {
            (!text.is_empty()).then(|| text.clone())
        }
        ChatCompletionReasoningDetail::Summary { summary, .. } => {
            (!summary.is_empty()).then(|| summary.clone())
        }
        ChatCompletionReasoningDetail::Encrypted { .. } => None,
    }
}

fn plain_reasoning_detail(text: String) -> ChatCompletionReasoningDetail {
    ChatCompletionReasoningDetail::Text {
        text,
        signature: None,
        id: None,
        format: None,
        index: None,
    }
}

fn reasoning_detail_index(detail: &ChatCompletionReasoningDetail) -> Option<u32> {
    match detail {
        ChatCompletionReasoningDetail::Text { index, .. }
        | ChatCompletionReasoningDetail::Summary { index, .. }
        | ChatCompletionReasoningDetail::Encrypted { index, .. } => *index,
    }
}

fn accumulate_reasoning_detail(
    details: &mut Vec<ChatCompletionReasoningDetail>,
    incoming: ChatCompletionReasoningDetail,
) -> TalosResult<()> {
    let Some(index) = reasoning_detail_index(&incoming) else {
        details.push(incoming);
        return Ok(());
    };
    let Some(existing) = details
        .iter_mut()
        .find(|detail| reasoning_detail_index(detail) == Some(index))
    else {
        details.push(incoming);
        return Ok(());
    };

    match (existing, incoming) {
        (
            ChatCompletionReasoningDetail::Text {
                text,
                signature,
                id,
                format,
                ..
            },
            ChatCompletionReasoningDetail::Text {
                text: incoming_text,
                signature: incoming_signature,
                id: incoming_id,
                format: incoming_format,
                ..
            },
        ) => {
            text.push_str(&incoming_text);
            merge_reasoning_metadata(signature, incoming_signature, "signature", index)?;
            merge_reasoning_metadata(id, incoming_id, "id", index)?;
            merge_reasoning_metadata(format, incoming_format, "format", index)
        }
        (
            ChatCompletionReasoningDetail::Summary {
                summary: target,
                id,
                format,
                ..
            },
            ChatCompletionReasoningDetail::Summary {
                summary: source,
                id: incoming_id,
                format: incoming_format,
                ..
            },
        )
        | (
            ChatCompletionReasoningDetail::Encrypted {
                data: target,
                id,
                format,
                ..
            },
            ChatCompletionReasoningDetail::Encrypted {
                data: source,
                id: incoming_id,
                format: incoming_format,
                ..
            },
        ) => {
            target.push_str(&source);
            merge_reasoning_metadata(id, incoming_id, "id", index)?;
            merge_reasoning_metadata(format, incoming_format, "format", index)
        }
        _ => Err(TalosError::new(
            ErrorCode::InvalidRequest,
            format!("reasoning detail index {index} changed type across stream chunks"),
        )),
    }
}

fn merge_reasoning_metadata(
    current: &mut Option<String>,
    incoming: Option<String>,
    field: &str,
    index: u32,
) -> TalosResult<()> {
    match (current.as_ref(), incoming) {
        (Some(current), Some(incoming)) if current != &incoming => Err(TalosError::new(
            ErrorCode::InvalidRequest,
            format!("reasoning detail index {index} changed {field} across stream chunks"),
        )),
        (None, Some(incoming)) => {
            *current = Some(incoming);
            Ok(())
        }
        _ => Ok(()),
    }
}

pub fn stream(response: ModelHttpResponse, provider_name: impl Into<String>) -> ChatStream {
    let provider_name = provider_name.into();
    super::chat_stream_from_model_blocks(model_blocks(
        response,
        ChatCompletionModelBlocks {
            item_prefix: provider_name.clone(),
            provider_name,
            reasoning_keys: &[],
            segment_after_boundary: false,
            ignore_empty_text: false,
            ignore_whitespace_reasoning: false,
            ignore_reasoning_after_assistant: false,
            reasoning_format: ChatReasoningStreamFormat::TextAliases,
        },
    ))
}

pub fn model_blocks(
    response: ModelHttpResponse,
    options: ChatCompletionModelBlocks,
) -> ModelBlockStream {
    model_blocks_with_usage(response, options, usage)
}

/// Decodes model blocks using the calling provider's wire usage type and mapper.
pub fn model_blocks_with_usage<U: DeserializeOwned + 'static>(
    response: ModelHttpResponse,
    options: ChatCompletionModelBlocks,
    map_usage: fn(U) -> TalosResult<Usage>,
) -> ModelBlockStream {
    let provider_name = options.provider_name.clone();
    let mut state = ModelBlockState::default();
    let mut tool_acc: HashMap<usize, ModelToolAcc> = HashMap::new();
    let tool_definitions = response.tool_definition_count();
    let mut final_finish_reason: Option<String> = None;
    let mut final_usage: Option<Usage> = None;

    drive_sse_json_stream(response, provider_name, move |input, request_context| {
        let mut events = Vec::new();
        let event = match input {
            SseJsonInput::Done | SseJsonInput::Eof => {
                let eof = matches!(input, SseJsonInput::Eof);
                let tool_indices = tool_acc.len();
                let parsed_calls = state.tool_started.len();
                let fallback = !eof && final_finish_reason.is_none();
                // Never log arbitrary wire values or infer a successful stop on EOF.
                let finish_reason = match final_finish_reason.as_deref() {
                    Some(
                        reason @ ("stop" | "length" | "tool_calls" | "content_filter"
                        | "function_call"),
                    ) => reason,
                    Some(_) => "other",
                    None if eof => "missing",
                    None => "stop",
                };
                if eof
                    || fallback
                    || tool_indices != parsed_calls
                    || (matches!(finish_reason, "tool_calls" | "function_call")
                        && parsed_calls == 0)
                {
                    tracing::warn!(
                        event = "chat_stream_finish",
                        context = request_context,
                        finish_reason,
                        eof,
                        fallback,
                        tool_definitions,
                        tool_indices,
                        parsed_calls,
                        "Incomplete Chat SSE finish metadata"
                    );
                } else {
                    tracing::trace!(
                        event = "chat_stream_finish",
                        context = request_context,
                        finish_reason,
                        fallback,
                        tool_definitions,
                        tool_indices,
                        parsed_calls,
                        "Chat SSE finished"
                    );
                }
                if eof {
                    return Ok(SseJsonControl::Stop(events));
                }
                complete_open_model_blocks(&mut events, &mut state, &options);
                complete_reasoning_output(&mut events, &mut state);
                events.push(ModelBlockStreamEvent::Done {
                    finish_reason: final_finish_reason
                        .take()
                        .or_else(|| Some("stop".to_owned())),
                    usage: final_usage.clone(),
                });
                return Ok(SseJsonControl::Stop(events));
            }
            SseJsonInput::Event(event) => event,
        };

        if let Some(error) = crate::error::stream_event_error(&event, request_context) {
            return Err(error);
        }
        if let Some(result) = event
            .get("usage")
            .and_then(|value| serde_json::from_value::<U>(value.clone()).ok())
            .map(map_usage)
        {
            final_usage = Some(result?);
        }

        let choice = first_choice(&event);
        let choice_index = choice_index(choice);
        let delta_object = choice.and_then(|c| c.get("delta"));

        let details = (options.reasoning_format != ChatReasoningStreamFormat::TextAliases)
            .then(|| delta_object.and_then(|delta| delta.get("reasoning_details")))
            .flatten()
            .and_then(Value::as_array)
            .filter(|details| !details.is_empty());
        if let Some(details) = details {
            // Auto may discover structured continuation after a plain
            // prelude. Retain that text before the structured blocks.
            if options.reasoning_format == ChatReasoningStreamFormat::Auto
                && state.reasoning_details.is_empty()
                && !state.reasoning_text.is_empty()
            {
                state
                    .reasoning_details
                    .push(plain_reasoning_detail(state.reasoning_text.clone()));
            }
            for raw_detail in details {
                let detail =
                    serde_json::from_value::<ChatCompletionReasoningDetail>(raw_detail.clone())
                        .map_err(|error| {
                            TalosError::new(
                                ErrorCode::InvalidRequest,
                                format!(
                                    "{} reasoning detail is invalid: {error}",
                                    options.provider_name
                                ),
                            )
                        })?;
                let display_delta = reasoning_detail_display(&detail);
                accumulate_reasoning_detail(&mut state.reasoning_details, detail)?;
                if let Some(display_delta) = display_delta {
                    push_reasoning_delta(
                        &mut events,
                        &mut state,
                        choice_index,
                        &options,
                        display_delta,
                    );
                }
            }
        }

        let read_aliases = match options.reasoning_format {
            ChatReasoningStreamFormat::TextAliases => true,
            ChatReasoningStreamFormat::StructuredDetails => false,
            ChatReasoningStreamFormat::Auto => details.is_none(),
        };
        if read_aliases {
            if let Some(reasoning_delta) = delta_object
                .and_then(|delta| reasoning_delta(delta, options.reasoning_keys))
                .filter(|delta| !options.ignore_whitespace_reasoning || !delta.trim().is_empty())
                .filter(|_| {
                    !options.ignore_reasoning_after_assistant
                        || !has_seen_assistant_text(&state, choice_index)
                })
            {
                if options.reasoning_format == ChatReasoningStreamFormat::Auto
                    && !state.reasoning_details.is_empty()
                {
                    state
                        .reasoning_details
                        .push(plain_reasoning_detail(reasoning_delta.clone()));
                }
                push_reasoning_delta(
                    &mut events,
                    &mut state,
                    choice_index,
                    &options,
                    reasoning_delta,
                );
            }
        }

        if let Some(delta) = delta_object
            .and_then(|d| d.get("content"))
            .and_then(|t| t.as_str())
            .filter(|delta| !options.ignore_empty_text || !delta.is_empty())
        {
            push_choice_delta(
                &mut events,
                &mut state,
                ChoiceBlockKind::Assistant,
                choice_index,
                &options,
                ModelBlockDelta::AssistantText {
                    delta: delta.to_string(),
                },
            );
        }

        if let Some(tool_calls) = delta_object
            .and_then(|d| d.get("tool_calls"))
            .and_then(|t| t.as_array())
        {
            apply_tool_call_deltas(&mut events, &mut state, &mut tool_acc, tool_calls, &options);
        }

        if let Some(finish_reason) = finish_reason(choice) {
            final_finish_reason = Some(finish_reason.to_string());
            complete_open_model_blocks(&mut events, &mut state, &options);
            complete_reasoning_output(&mut events, &mut state);
        }

        Ok(SseJsonControl::Continue(events))
    })
}

fn push_reasoning_delta(
    events: &mut Vec<ModelBlockStreamEvent>,
    state: &mut ModelBlockState,
    choice_index: usize,
    options: &ChatCompletionModelBlocks,
    delta: String,
) {
    state.reasoning_text.push_str(&delta);
    push_choice_delta(
        events,
        state,
        ChoiceBlockKind::Reasoning,
        choice_index,
        options,
        ModelBlockDelta::ReasoningText { delta },
    );
}

fn apply_tool_call_deltas(
    events: &mut Vec<ModelBlockStreamEvent>,
    state: &mut ModelBlockState,
    tool_acc: &mut HashMap<usize, ModelToolAcc>,
    tool_calls: &[Value],
    options: &ChatCompletionModelBlocks,
) {
    for tool_call_delta in tool_calls {
        let index = tool_call_delta
            .get("index")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as usize;
        let entry = tool_acc.entry(index).or_default();
        if let Some(id) = tool_call_delta
            .get("id")
            .and_then(|v| v.as_str())
            .filter(|value| !value.trim().is_empty())
        {
            entry.id = Some(id.to_owned());
        }
        if let Some(name) = tool_call_delta
            .get("function")
            .and_then(|f| f.get("name"))
            .and_then(|v| v.as_str())
            .filter(|value| !value.trim().is_empty())
        {
            entry.name = Some(name.to_owned());
        }
        if entry.name.is_some() {
            ensure_tool_model_block(events, state, index, entry, options);
        }
        if let Some(arguments_delta) = tool_call_delta
            .get("function")
            .and_then(|f| f.get("arguments"))
            .and_then(|v| v.as_str())
        {
            entry.arguments.push_str(arguments_delta);
        }
        if state.tool_started.get(&index) == Some(&true)
            && entry.emitted_arguments_len < entry.arguments.len()
        {
            let delta = entry.arguments[entry.emitted_arguments_len..].to_string();
            entry.emitted_arguments_len = entry.arguments.len();
            events.push(ModelBlockStreamEvent::BlockDelta {
                model_item_id: tool_model_item_id(index, options),
                delta: ModelBlockDelta::ToolArguments { delta },
            });
        }
    }
}

fn first_choice(event: &Value) -> Option<&Value> {
    event
        .get("choices")
        .and_then(|c| c.as_array())
        .and_then(|arr| arr.first())
}

fn choice_index(choice: Option<&Value>) -> usize {
    choice
        .and_then(|c| c.get("index"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as usize
}

fn finish_reason(choice: Option<&Value>) -> Option<&str> {
    choice
        .and_then(|c| c.get("finish_reason"))
        .and_then(|r| r.as_str())
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum ChoiceBlockKind {
    Reasoning,
    Assistant,
}

impl ChoiceBlockKind {
    fn item_suffix(self) -> &'static str {
        match self {
            Self::Reasoning => "reasoning",
            Self::Assistant => "assistant",
        }
    }

    fn provider_suffix(self) -> &'static str {
        match self {
            Self::Reasoning => "reasoning",
            Self::Assistant => "message",
        }
    }

    fn model_kind(self) -> ModelBlockKind {
        match self {
            Self::Reasoning => ModelBlockKind::Reasoning,
            Self::Assistant => ModelBlockKind::AssistantText,
        }
    }
}

fn choice_model_item_id(
    kind: ChoiceBlockKind,
    choice_index: usize,
    segment: usize,
    options: &ChatCompletionModelBlocks,
) -> String {
    let suffix = kind.item_suffix();
    if !options.segment_after_boundary || segment == 0 {
        format!("{}-choice-{choice_index}-{suffix}", options.item_prefix)
    } else {
        format!(
            "{}-choice-{choice_index}-{suffix}-{segment}",
            options.item_prefix
        )
    }
}

fn push_choice_delta(
    events: &mut Vec<ModelBlockStreamEvent>,
    state: &mut ModelBlockState,
    kind: ChoiceBlockKind,
    choice_index: usize,
    options: &ChatCompletionModelBlocks,
    delta: ModelBlockDelta,
) {
    let entry = state.choices.entry((kind, choice_index)).or_default();
    let model_item_id = choice_model_item_id(kind, choice_index, entry.segment, options);
    if !entry.started {
        entry.started = true;
        events.push(ModelBlockStreamEvent::BlockStarted(ModelBlockStarted {
            model_item_id: model_item_id.clone(),
            provider_item_id: Some(format!("choice:{choice_index}:{}", kind.provider_suffix())),
            kind: kind.model_kind(),
            output_phase: ModelOutputPhase::Unknown,
            tool_call: None,
        }));
    }
    events.push(ModelBlockStreamEvent::BlockDelta {
        model_item_id,
        delta,
    });
}

fn has_seen_assistant_text(state: &ModelBlockState, choice_index: usize) -> bool {
    state
        .choices
        .get(&(ChoiceBlockKind::Assistant, choice_index))
        .is_some_and(|progress| progress.started || progress.segment > 0)
}

fn tool_model_item_id(index: usize, options: &ChatCompletionModelBlocks) -> String {
    format!("{}-tool-{index}", options.item_prefix)
}

fn ensure_tool_model_block(
    events: &mut Vec<ModelBlockStreamEvent>,
    state: &mut ModelBlockState,
    index: usize,
    acc: &ModelToolAcc,
    options: &ChatCompletionModelBlocks,
) {
    if state.tool_started.get(&index) == Some(&true) {
        return;
    }
    state.tool_started.insert(index, true);
    events.push(ModelBlockStreamEvent::BlockStarted(ModelBlockStarted {
        model_item_id: tool_model_item_id(index, options),
        provider_item_id: acc.id.clone(),
        kind: ModelBlockKind::ToolCall,
        output_phase: ModelOutputPhase::Unknown,
        tool_call: Some(ModelToolCallStart {
            index,
            call_id: acc.id.clone(),
            tool_name: acc.name.clone(),
        }),
    }));
}

fn complete_open_model_blocks(
    events: &mut Vec<ModelBlockStreamEvent>,
    state: &mut ModelBlockState,
    options: &ChatCompletionModelBlocks,
) {
    let mut keys: Vec<_> = state
        .choices
        .iter()
        .filter_map(|(&key, progress)| progress.started.then_some(key))
        .collect();
    // Complete reasoning blocks before assistant text blocks, preserving index order.
    keys.sort_by_key(|&(kind, index)| (matches!(kind, ChoiceBlockKind::Assistant), index));
    for (kind, index) in keys {
        let progress = state.choices.get_mut(&(kind, index)).unwrap();
        progress.started = false;
        events.push(ModelBlockStreamEvent::BlockCompleted(ModelBlockCompleted {
            model_item_id: choice_model_item_id(kind, index, progress.segment, options),
        }));
        if options.segment_after_boundary {
            progress.segment += 1;
        }
    }

    let tool_ids: Vec<_> = state
        .tool_started
        .iter()
        .filter_map(|(index, started)| started.then_some(*index))
        .collect();
    for index in tool_ids {
        state.tool_started.insert(index, false);
        events.push(ModelBlockStreamEvent::BlockCompleted(ModelBlockCompleted {
            model_item_id: tool_model_item_id(index, options),
        }));
    }
}

fn complete_reasoning_output(events: &mut Vec<ModelBlockStreamEvent>, state: &mut ModelBlockState) {
    if state.reasoning_completed
        || (state.reasoning_text.is_empty() && state.reasoning_details.is_empty())
    {
        return;
    }
    state.reasoning_completed = true;
    let reasoning_text = state.reasoning_text.clone();
    let display_text = (!reasoning_text.is_empty()).then_some(reasoning_text.clone());
    let continuation = if state.reasoning_details.is_empty() {
        ReasoningContinuation::Text(reasoning_text)
    } else {
        ReasoningContinuation::Blocks(
            std::mem::take(&mut state.reasoning_details)
                .into_iter()
                .map(ChatCompletionReasoningDetail::into_reasoning_block)
                .collect(),
        )
    };
    events.push(ModelBlockStreamEvent::ReasoningCompleted {
        output: ReasoningOutput {
            display_text: display_text.into_iter().collect(),
            continuation: Some(continuation),
        },
    });
}
