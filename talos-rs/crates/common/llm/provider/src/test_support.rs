//! Local model transport fixtures for adapter tests.
use crate::{ChatStream, ModelBlockDelta, ModelBlockStream, ModelBlockStreamEvent};
use std::sync::{Arc, Mutex};
use talos_error::{TalosError, TalosResult};

pub use talos_llm_mock::{read_http_request, request_parts, MockHttpServer, MockResponse};

#[derive(Clone, Default)]
pub struct LogBytes(pub Arc<Mutex<Vec<u8>>>);

impl LogBytes {
    pub fn take_string(&self) -> String {
        let bytes = std::mem::take(&mut *self.0.lock().unwrap());
        String::from_utf8(bytes).expect("captured tracing logs should be valid UTF-8")
    }

    pub fn clear(&self) {
        self.0.lock().unwrap().clear();
    }

    pub fn is_empty(&self) -> bool {
        self.0.lock().unwrap().is_empty()
    }
}

impl std::io::Write for LogBytes {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Capture JSON-formatted tracing logs within the current thread for assertions.
pub fn capture_logs() -> (LogBytes, tracing::subscriber::DefaultGuard) {
    let log = LogBytes::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .json()
        .with_writer(move || writer.clone())
        .finish();
    (log, tracing::subscriber::set_default(subscriber))
}

#[cfg(test)]
pub(crate) async fn post_test_json(
    url: String,
    protocol: crate::LlmProtocol,
    stream: bool,
) -> crate::http::ModelHttpResponse {
    use crate::http::{ModelHttpContext, ProviderHttpClients, TlsVerification};
    ProviderHttpClients::new(reqwest::Client::builder, None, TlsVerification::Verify)
        .unwrap()
        .post_json(
            url,
            reqwest::header::HeaderMap::new(),
            &serde_json::json!({}),
            ModelHttpContext {
                provider: "test",
                model: "test",
                protocol,
                stream,
            },
        )
        .send_accepted("Test")
        .await
        .unwrap()
}

pub async fn collect_chat_text(mut stream: ChatStream) -> TalosResult<String> {
    let mut text = String::new();
    while let Some(chunk) = stream.next().await {
        text.push_str(&chunk?.delta);
    }
    Ok(text)
}

pub async fn collect_model_events(mut stream: ModelBlockStream) -> Vec<ModelBlockStreamEvent> {
    let mut events = Vec::new();
    while let Some(event) = stream.next().await {
        let event = event.expect("model block event should succeed");
        let done = matches!(event, ModelBlockStreamEvent::Done { .. });
        events.push(event);
        if done {
            break;
        }
    }
    events
}

pub async fn collect_first_model_error(mut stream: ModelBlockStream) -> TalosError {
    while let Some(event) = stream.next().await {
        if let Err(err) = event {
            return err;
        }
    }
    panic!("stream should emit an error");
}

pub fn collect_tool_arguments(
    events: &[ModelBlockStreamEvent],
    target_item_id: Option<&str>,
) -> String {
    events
        .iter()
        .filter_map(|event| match event {
            ModelBlockStreamEvent::BlockDelta {
                model_item_id,
                delta: ModelBlockDelta::ToolArguments { delta },
            } if target_item_id.is_none_or(|id| id == model_item_id) => Some(delta.as_str()),
            _ => None,
        })
        .collect()
}

pub async fn assert_invalid_sse_json(open: impl AsyncFnOnce(String) -> ModelBlockStream) {
    let server = MockHttpServer::start(vec![MockResponse::sse("data: {not-json}\n\n")]).await;
    let err = collect_first_model_error(open(server.url()).await).await;
    assert!(err.to_string().contains("invalid SSE JSON"), "{err}");
}

#[track_caller]
pub fn assert_text_delta(events: &[ModelBlockStreamEvent], item_id: &str, text: &str) {
    assert!(events.iter().any(|event| matches!(
        event,
        ModelBlockStreamEvent::BlockDelta { model_item_id, delta: ModelBlockDelta::AssistantText { delta } }
            if model_item_id == item_id && delta == text
    )), "missing {item_id} text {text:?} in {events:?}");
}

#[track_caller]
pub fn assert_block_completed(events: &[ModelBlockStreamEvent], item_id: &str) {
    assert!(
        events.iter().any(|event| matches!(
            event,
            ModelBlockStreamEvent::BlockCompleted(completed) if completed.model_item_id == item_id
        )),
        "missing completion for {item_id} in {events:?}"
    );
}
