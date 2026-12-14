pub mod chat;
pub mod messages;
pub mod responses;

use crate::{
    http::ModelHttpResponse, ChatChunk, ChatResponse, ChatStream, LlmProtocol, ModelBlockDelta,
    ModelBlockStream, ModelBlockStreamEvent, ReasoningEffort,
};
use base64::Engine;
use futures_util::StreamExt;
use serde_json::Value;
use talos_error::{TalosError, TalosResult};
use tokio::sync::mpsc;

pub(super) fn base64_data(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

pub(super) fn data_url(media_type: &str, bytes: &[u8]) -> String {
    format!("data:{media_type};base64,{}", base64_data(bytes))
}

/// Map a reasoning effort enum to its wire string.
pub fn wire_effort(effort: ReasoningEffort) -> &'static str {
    match effort {
        ReasoningEffort::Light => "low",
        ReasoningEffort::Medium => "medium",
        ReasoningEffort::High => "high",
        ReasoningEffort::XHigh => "xhigh",
        ReasoningEffort::Max => "max",
    }
}

/// Map an optional reasoning effort enum to its wire string, defaulting to `"none"`.
pub fn wire_effort_or_none(effort: Option<ReasoningEffort>) -> String {
    effort.map_or("none", wire_effort).to_owned()
}

/// Decode a successful Chat Completions response with the adapter's diagnostic labels.
pub async fn decode_chat(
    response: ModelHttpResponse,
    operation: &'static str,
    provider: &str,
) -> TalosResult<ChatResponse> {
    chat::chat_response(response.json(operation).await?, provider)
}

pub async fn decode_messages(
    response: ModelHttpResponse,
    operation: &'static str,
) -> TalosResult<ChatResponse> {
    messages::chat_response(response.json(operation).await?)
}

pub async fn decode_responses(
    response: ModelHttpResponse,
    operation: &'static str,
) -> TalosResult<ChatResponse> {
    let context = response.request_context();
    responses::chat_response(response.json(operation).await?)
        .map_err(|error| error.context(context))
}

/// Decode a successful non-streaming response according to the selected wire protocol.
pub async fn decode_response(
    protocol: LlmProtocol,
    response: ModelHttpResponse,
    operation: &'static str,
    provider: &str,
) -> TalosResult<ChatResponse> {
    match protocol {
        LlmProtocol::Chat => decode_chat(response, operation, provider).await,
        LlmProtocol::Messages => decode_messages(response, operation).await,
        LlmProtocol::Responses => decode_responses(response, operation).await,
    }
}

/// Stream plain text chunks according to the selected wire protocol.
pub fn stream_protocol(
    protocol: LlmProtocol,
    response: ModelHttpResponse,
    provider_name: impl Into<String>,
) -> ChatStream {
    match protocol {
        LlmProtocol::Chat => chat::stream(response, provider_name),
        LlmProtocol::Messages => messages::stream(response, provider_name),
        LlmProtocol::Responses => responses::stream(response, provider_name),
    }
}

/// Project a provider-neutral model block stream onto the plain-text chunk stream API.
pub fn chat_stream_from_model_blocks(mut blocks: ModelBlockStream) -> ChatStream {
    let (tx, rx) = mpsc::channel(100);
    tokio::spawn(async move {
        while let Some(event) =
            tokio::select! { _ = tx.closed() => return, next = blocks.next() => next }
        {
            let chunk = match event {
                Ok(ModelBlockStreamEvent::BlockDelta {
                    delta: ModelBlockDelta::AssistantText { delta },
                    ..
                }) => Ok(ChatChunk {
                    delta,
                    finish_reason: None,
                }),
                Ok(ModelBlockStreamEvent::Done { finish_reason, .. }) => Ok(ChatChunk {
                    delta: String::new(),
                    finish_reason,
                }),
                Ok(_) => continue,
                Err(error) => Err(error),
            };
            if tx.send(chunk).await.is_err() {
                return;
            }
        }
    });
    ChatStream::new(rx)
}

pub(super) enum SseJsonInput {
    Event(Value),
    Done,
    Eof,
}

pub(super) enum SseJsonControl<T = ModelBlockStreamEvent> {
    Continue(Vec<T>),
    Stop(Vec<T>),
}

/// Drive a byte-level SSE stream into JSON frames and forward emitted model block events.
pub(super) fn drive_sse_json_stream<F>(
    response: ModelHttpResponse,
    provider_name: impl Into<String>,
    on_frame: F,
) -> ModelBlockStream
where
    F: FnMut(SseJsonInput, &str) -> TalosResult<SseJsonControl> + Send + 'static,
{
    ModelBlockStream::new(drive_sse_json_rx(
        response,
        provider_name,
        "model block stream",
        on_frame,
    ))
}

/// Drive a byte-level SSE stream into JSON frames and forward plain-text chat chunks.
pub(super) fn drive_sse_chat_stream<F>(
    response: ModelHttpResponse,
    provider_name: impl Into<String>,
    on_frame: F,
) -> ChatStream
where
    F: FnMut(SseJsonInput, &str) -> TalosResult<SseJsonControl<ChatChunk>> + Send + 'static,
{
    ChatStream::new(drive_sse_json_rx(
        response,
        provider_name,
        "stream",
        on_frame,
    ))
}

fn drive_sse_json_rx<T, F>(
    response: ModelHttpResponse,
    provider_name: impl Into<String>,
    stream_label: &'static str,
    mut on_frame: F,
) -> mpsc::Receiver<TalosResult<T>>
where
    T: Send + 'static,
    F: FnMut(SseJsonInput, &str) -> TalosResult<SseJsonControl<T>> + Send + 'static,
{
    let (tx, rx) = mpsc::channel(100);
    let provider_name = provider_name.into();
    tokio::spawn(async move {
        let request_context = response.request_context();
        let mut stream = crate::http::response_bytes_stream(response);
        let mut decoder = crate::SseLineDecoder::new();
        let mut event_name: Option<String> = None;
        while let Some(chunk) =
            tokio::select! { _ = tx.closed() => return, next = stream.next() => next }
        {
            let bytes = match chunk {
                Ok(bytes) => bytes,
                Err(error) => {
                    let _ = tx
                        .send(Err(crate::error::transport_error(
                            "Model response stream",
                            error,
                        )
                        .context(&request_context)))
                        .await;
                    return;
                }
            };
            for line in decoder.push(&bytes) {
                let line = match line {
                    Ok(line) => line,
                    Err(error) => {
                        let _ = tx.send(Err(error.context(&request_context))).await;
                        return;
                    }
                };
                if let Some(name) = line.strip_prefix("event:") {
                    event_name = Some(name.trim().to_owned());
                    continue;
                }
                if line.is_empty() {
                    event_name = None;
                }
                let Some(data) = sse_data(&line) else {
                    continue;
                };
                let input = if data == "[DONE]" {
                    event_name = None;
                    SseJsonInput::Done
                } else {
                    let mut event = match serde_json::from_str::<Value>(data) {
                        Ok(event) => event,
                        Err(error) => {
                            let failure = TalosError::internal_with_source(
                                "Model response stream invalid SSE JSON; technical details were withheld.",
                                error,
                            )
                            .context(format!("{provider_name} {stream_label} invalid SSE JSON"))
                            .context(&request_context);
                            let _ = tx.send(Err(failure)).await;
                            return;
                        }
                    };
                    if let Some((name, object)) = event_name.take().zip(event.as_object_mut()) {
                        object.entry("type").or_insert(Value::String(name));
                    }
                    SseJsonInput::Event(event)
                };
                match on_frame(input, &request_context) {
                    Ok(SseJsonControl::Continue(events)) => {
                        if !forward_stream_items(&tx, events).await {
                            return;
                        }
                    }
                    Ok(SseJsonControl::Stop(events)) => {
                        let _ = forward_stream_items(&tx, events).await;
                        return;
                    }
                    Err(error) => {
                        let _ = tx.send(Err(error)).await;
                        return;
                    }
                }
            }
        }
        match on_frame(SseJsonInput::Eof, &request_context) {
            Ok(SseJsonControl::Continue(events) | SseJsonControl::Stop(events)) => {
                let _ = forward_stream_items(&tx, events).await;
            }
            Err(error) => {
                let _ = tx.send(Err(error)).await;
            }
        }
    });
    rx
}

async fn forward_stream_items<T>(tx: &mpsc::Sender<TalosResult<T>>, events: Vec<T>) -> bool {
    for event in events {
        if tx.send(Ok(event)).await.is_err() {
            return false;
        }
    }
    true
}

fn sse_data(line: &str) -> Option<&str> {
    line.strip_prefix("data:")
        .map(str::trim_start)
        .filter(|data| !data.is_empty())
}

#[cfg(test)]
mod test_fixtures;
