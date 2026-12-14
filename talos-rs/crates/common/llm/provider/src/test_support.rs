//! Local model transport fixtures for adapter tests.
use crate::{ChatStream, ModelBlockDelta, ModelBlockStream, ModelBlockStreamEvent};
use serde_json::Value;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use talos_error::{TalosError, TalosResult};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

/// Scripted HTTP response served by [`MockHttpServer`].
#[derive(Clone)]
pub struct MockResponse {
    pub status: &'static str,
    pub content_type: &'static str,
    pub headers: Vec<(String, String)>,
    pub chunks: Vec<(Duration, String)>,
    pub missing_bytes: usize,
    pub wait_for_disconnect: bool,
}

impl MockResponse {
    pub fn json(body: impl Into<String>) -> Self {
        Self::status("200 OK", "application/json", body)
    }

    pub fn sse(body: impl Into<String>) -> Self {
        Self::status("200 OK", "text/event-stream", body)
    }

    pub fn sse_chunks(chunks: Vec<String>) -> Self {
        Self::sse("").with_chunks(
            chunks
                .into_iter()
                .map(|chunk| (Duration::ZERO, chunk))
                .collect(),
        )
    }

    pub fn status(
        status: &'static str,
        content_type: &'static str,
        body: impl Into<String>,
    ) -> Self {
        Self {
            status,
            content_type,
            headers: Vec::new(),
            chunks: vec![(Duration::ZERO, body.into())],
            missing_bytes: 0,
            wait_for_disconnect: false,
        }
    }

    pub fn with_chunks(mut self, chunks: Vec<(Duration, String)>) -> Self {
        self.chunks = chunks;
        self
    }

    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    pub fn with_missing_bytes(mut self, missing_bytes: usize) -> Self {
        self.missing_bytes = missing_bytes;
        self
    }

    pub fn wait_for_disconnect(mut self) -> Self {
        self.wait_for_disconnect = true;
        self
    }

    fn format_headers(&self) -> String {
        let content_length: usize = self.chunks.iter().map(|(_, c)| c.len()).sum();
        let mut header = format!(
            "HTTP/1.1 {}\r\ncontent-type: {}\r\n",
            self.status, self.content_type
        );
        for (name, value) in &self.headers {
            header.push_str(&format!("{name}: {value}\r\n"));
        }
        if self.status.starts_with("429")
            && !self
                .headers
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case("retry-after"))
        {
            header.push_str("retry-after: 0\r\n");
        }
        if !self.wait_for_disconnect {
            header.push_str(&format!(
                "content-length: {}\r\n",
                content_length + self.missing_bytes
            ));
        }
        header.push_str("connection: close\r\n\r\n");
        header
    }
}

/// Reusable local loopback HTTP server recording all admitted requests.
pub struct MockHttpServer {
    url: String,
    requests: Arc<Mutex<Vec<Vec<u8>>>>,
    task: Option<JoinHandle<()>>,
}

impl MockHttpServer {
    pub async fn start(replies: Vec<MockResponse>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("test server should bind");
        let address = listener
            .local_addr()
            .expect("test server address should exist");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let observed = requests.clone();
        let task = tokio::spawn(async move {
            let mut stalled_sockets = Vec::new();
            for reply in replies {
                let (mut socket, _) = listener.accept().await.expect("request should arrive");
                let bytes = read_http_request(&mut socket).await;
                observed.lock().unwrap().push(bytes);
                if socket
                    .write_all(reply.format_headers().as_bytes())
                    .await
                    .is_err()
                {
                    return;
                }
                for (delay, chunk) in reply.chunks {
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                    if socket.write_all(chunk.as_bytes()).await.is_err() {
                        return;
                    }
                }
                if reply.wait_for_disconnect {
                    let _ = socket.read(&mut [0]).await;
                } else if reply.missing_bytes != 0 {
                    stalled_sockets.push(socket);
                }
            }
        });
        Self {
            url: format!("http://{address}"),
            requests,
            task: Some(task),
        }
    }

    pub fn url(&self) -> String {
        self.url.clone()
    }

    pub fn url_with_path(&self, path: &str) -> String {
        format!("{}/{}", self.url, path.trim_start_matches('/'))
    }

    pub fn raw_requests(&self) -> Vec<Vec<u8>> {
        self.requests.lock().unwrap().clone()
    }

    pub fn requests(&self) -> Vec<(String, Value)> {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .map(|raw| request_parts(raw))
            .collect()
    }

    pub async fn finish(mut self) -> Vec<(String, Value)> {
        if let Some(task) = self.task.take() {
            task.await.expect("mock server task should finish");
        }
        self.requests()
    }
}

impl Drop for MockHttpServer {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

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

/// Read the complete Content-Length request used by local provider fixtures.
pub async fn read_http_request(socket: &mut TcpStream) -> Vec<u8> {
    let mut request = Vec::new();
    let mut buffer = [0; 4096];
    loop {
        let count = socket.read(&mut buffer).await.expect("request should read");
        assert_ne!(count, 0, "request ended before its body");
        request.extend_from_slice(&buffer[..count]);
        if let Some(offset) = request.windows(4).position(|part| part == b"\r\n\r\n") {
            let headers = std::str::from_utf8(&request[..offset]).unwrap();
            let length: usize = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length").then_some(value)
                })
                .expect("request should have content length")
                .trim()
                .parse()
                .unwrap();
            if request.len() >= offset + 4 + length {
                request.truncate(offset + 4 + length);
                return request;
            }
        }
    }
}

pub fn request_parts(request: &[u8]) -> (String, Value) {
    let offset = request
        .windows(4)
        .position(|part| part == b"\r\n\r\n")
        .unwrap()
        + 4;
    (
        std::str::from_utf8(&request[..offset]).unwrap().to_owned(),
        serde_json::from_slice(&request[offset..]).expect("request JSON should be valid"),
    )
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
