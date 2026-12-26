//! Shared deterministic HTTP mock server for Talos LLM tests and the `mockllm` CLI.

mod script;

pub use script::{
    MockScript, RequestExpectation, ScriptResponse, ScriptStep, ToolCallReply, WireChunk,
};

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::future::Future;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{oneshot, Notify};
use tokio::task::{JoinHandle, JoinSet};

type AsyncHandler = Arc<
    dyn Fn(
            String,
            BTreeMap<String, String>,
            Value,
        ) -> Pin<Box<dyn Future<Output = Option<MockResponse>> + Send>>
        + Send
        + Sync,
>;

const SHUTDOWN_DRAIN_TIMEOUT: Duration = Duration::from_millis(250);

/// Scripted HTTP response served by [`MockHttpServer`].
#[derive(Clone, Debug)]
pub struct MockResponse {
    pub status: String,
    pub content_type: String,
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
        status: impl Into<String>,
        content_type: impl Into<String>,
        body: impl Into<String>,
    ) -> Self {
        Self {
            status: status.into(),
            content_type: content_type.into(),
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
        assert!(
            !self.status.contains(['\r', '\n']) && !self.content_type.contains(['\r', '\n']),
            "HTTP status and content-type must not contain CR or LF"
        );
        let content_length: usize = self.chunks.iter().map(|(_, c)| c.len()).sum();
        let mut header = format!(
            "HTTP/1.1 {}\r\ncontent-type: {}\r\n",
            self.status, self.content_type
        );
        for (name, value) in &self.headers {
            assert!(
                !name.contains(['\r', '\n', ':']) && !value.contains(['\r', '\n']),
                "HTTP response headers must not contain CR or LF"
            );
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

    async fn write_to(&self, socket: &mut TcpStream) -> bool {
        if socket
            .write_all(self.format_headers().as_bytes())
            .await
            .is_err()
        {
            return false;
        }
        let _ = socket.flush().await;
        for (delay, chunk) in &self.chunks {
            if !delay.is_zero() {
                tokio::time::sleep(*delay).await;
            }
            if !chunk.is_empty() && socket.write_all(chunk.as_bytes()).await.is_err() {
                return false;
            }
            let _ = socket.flush().await;
        }
        if self.wait_for_disconnect {
            let _ = socket.read(&mut [0]).await;
        }
        true
    }
}

enum ServerMode {
    Raw(Vec<MockResponse>),
    Script(MockScript),
    Dynamic {
        handler: AsyncHandler,
        record_requests: bool,
    },
}

struct ServerState {
    steps: Vec<ScriptStep>,
    observed: usize,
    requests: Vec<Vec<u8>>,
    errors: Vec<String>,
}

/// Reusable local loopback HTTP server for raw replies, scripts, and dynamic handlers.
pub struct MockHttpServer {
    url: String,
    state: Arc<Mutex<ServerState>>,
    request_notify: Arc<Notify>,
    shutdown_tx: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<()>>,
}

const LOOPBACK_EPHEMERAL: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);

impl MockHttpServer {
    /// Start a server serving a fixed sequence of raw [`MockResponse`] values.
    pub async fn start(replies: Vec<MockResponse>) -> Self {
        Self::start_mode(LOOPBACK_EPHEMERAL, ServerMode::Raw(replies))
            .await
            .expect("test server should bind")
    }

    /// Start a server using a synchronous `(path, body) -> MockResponse` handler.
    pub async fn start_with_handler<F>(handler: F) -> Self
    where
        F: Fn(&str, &Value) -> MockResponse + Send + Sync + 'static,
    {
        let handler = Arc::new(handler);
        let async_handler: AsyncHandler = Arc::new(move |path, _headers, body| {
            let handler = handler.clone();
            Box::pin(async move { Some(handler(&path, &body)) })
        });
        Self::start_mode(
            LOOPBACK_EPHEMERAL,
            ServerMode::Dynamic {
                handler: async_handler,
                record_requests: true,
            },
        )
        .await
        .expect("test server should bind")
    }

    /// Start a scripted server validating each ordered request against its step.
    pub async fn start_script(script: MockScript) -> io::Result<Self> {
        for (idx, step) in script.steps.iter().enumerate() {
            step.response.validate().map_err(|reason| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("step #{idx} response invalid: {reason}"),
                )
            })?;
        }
        Self::start_mode(LOOPBACK_EPHEMERAL, ServerMode::Script(script)).await
    }

    /// Start a dynamic server on `bind_addr` (used by `mockllm --stdio`, without retaining request history).
    pub async fn start_on_with_async_handler<F, Fut>(
        bind_addr: SocketAddr,
        handler: F,
    ) -> io::Result<Self>
    where
        F: Fn(String, BTreeMap<String, String>, Value) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Option<MockResponse>> + Send + 'static,
    {
        let async_handler: AsyncHandler =
            Arc::new(move |path, headers, body| Box::pin(handler(path, headers, body)));
        Self::start_mode(
            bind_addr,
            ServerMode::Dynamic {
                handler: async_handler,
                record_requests: false,
            },
        )
        .await
    }

    async fn start_mode(bind_addr: SocketAddr, mode: ServerMode) -> io::Result<Self> {
        let listener = TcpListener::bind(bind_addr).await?;
        let address = listener.local_addr()?;
        let (raw_replies, steps, dynamic, record_requests) = match mode {
            ServerMode::Raw(replies) => (Some(replies), Vec::new(), None, true),
            ServerMode::Script(script) => (None, script.steps, None, true),
            ServerMode::Dynamic {
                handler,
                record_requests,
            } => (None, Vec::new(), Some(handler), record_requests),
        };
        let state = Arc::new(Mutex::new(ServerState {
            steps,
            observed: 0,
            requests: Vec::new(),
            errors: Vec::new(),
        }));
        let request_notify = Arc::new(Notify::new());
        let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();

        let task_state = state.clone();
        let task_notify = request_notify.clone();
        let task = tokio::spawn(async move {
            let mut stalled_sockets = Vec::new();
            let mut raw_iter = raw_replies.map(IntoIterator::into_iter);
            let mut active = JoinSet::new();
            loop {
                let next_raw = match raw_iter.as_mut() {
                    Some(iter) => match iter.next() {
                        Some(reply) => Some(reply),
                        None => break,
                    },
                    None => None,
                };
                let (mut socket, _) = tokio::select! {
                    _ = &mut shutdown_rx => break,
                    accepted = listener.accept() => match accepted {
                        Ok(pair) => pair,
                        Err(_) => break,
                    },
                    Some(_) = active.join_next(), if !active.is_empty() => continue,
                };
                if let Some(reply) = next_raw {
                    let bytes = tokio::select! {
                        _ = &mut shutdown_rx => break,
                        bytes = read_http_request(&mut socket) => bytes,
                    };
                    {
                        let mut guard = task_state.lock().unwrap();
                        guard.observed += 1;
                        guard.requests.push(bytes);
                    }
                    task_notify.notify_waiters();
                    let wrote = tokio::select! {
                        _ = &mut shutdown_rx => break,
                        wrote = reply.write_to(&mut socket) => wrote,
                    };
                    if !wrote {
                        return;
                    }
                    if !reply.wait_for_disconnect && reply.missing_bytes != 0 {
                        stalled_sockets.push(socket);
                    }
                } else {
                    let conn_state = task_state.clone();
                    let conn_notify = task_notify.clone();
                    let conn_dynamic = dynamic.clone();
                    active.spawn(async move {
                        handle_connection(
                            socket,
                            conn_state,
                            conn_notify,
                            conn_dynamic,
                            record_requests,
                        )
                        .await;
                    });
                }
            }
            if !active.is_empty() {
                let _ = tokio::time::timeout(SHUTDOWN_DRAIN_TIMEOUT, async {
                    while active.join_next().await.is_some() {}
                })
                .await;
                active.abort_all();
                while active.join_next().await.is_some() {}
            }
        });

        Ok(Self {
            url: format!("http://{address}"),
            state,
            request_notify,
            shutdown_tx: Some(shutdown_tx),
            task: Some(task),
        })
    }

    pub fn url(&self) -> String {
        self.url.clone()
    }

    pub fn url_with_path(&self, path: &str) -> String {
        format!("{}/{}", self.url, path.trim_start_matches('/'))
    }

    pub fn raw_requests(&self) -> Vec<Vec<u8>> {
        self.state.lock().unwrap().requests.clone()
    }

    pub fn requests(&self) -> Vec<(String, Value)> {
        self.state
            .lock()
            .unwrap()
            .requests
            .iter()
            .map(|raw| request_parts(raw))
            .collect()
    }

    /// Wait until at least `count` model requests have been observed.
    pub async fn wait_for_request(&self, count: usize, timeout: Duration) -> Result<(), String> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = self.request_notify.notified();
            if self.state.lock().unwrap().observed >= count {
                return Ok(());
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() || tokio::time::timeout(remaining, notified).await.is_err() {
                let observed = self.state.lock().unwrap().observed;
                if observed >= count {
                    return Ok(());
                }
                return Err(format!(
                    "timed out waiting for {count} request(s); observed {observed}"
                ));
            }
        }
    }

    /// Verify all scripted steps were consumed with no unexpected or mismatched requests.
    pub fn verify(&self) -> Result<(), String> {
        let state = self.state.lock().unwrap();
        let mut failures = state.errors.clone();
        let consumed = state.observed.min(state.steps.len());
        let unused = state.steps.len().saturating_sub(consumed);
        if unused > 0 {
            failures.push(format!(
                "{unused} unused required step(s) (observed {consumed} of {} expected)",
                state.steps.len()
            ));
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures.join("; "))
        }
    }

    /// Await completion of a non-scripted [`MockHttpServer::start`] server.
    pub async fn finish(mut self) -> Vec<(String, Value)> {
        if let Some(task) = self.task.take() {
            task.await.expect("mock server task should finish");
        }
        self.requests()
    }

    /// Stop accepting, allow in-flight replies a bounded drain, abort held streams, and verify.
    pub async fn shutdown(mut self) -> Result<(), String> {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
        self.verify()
    }
}

impl Drop for MockHttpServer {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

async fn handle_connection(
    mut socket: TcpStream,
    state: Arc<Mutex<ServerState>>,
    notify: Arc<Notify>,
    dynamic: Option<AsyncHandler>,
    record_requests: bool,
) {
    let Ok(Some(raw)) = try_read_http_request(&mut socket).await else {
        return;
    };
    let (method, path, headers) = parse_head(&raw);
    if method == "GET" && path == "/__mock/observed" {
        let count = state.lock().unwrap().observed;
        let _ = MockResponse::json(count.to_string())
            .write_to(&mut socket)
            .await;
        return;
    }

    let reply = if let Some(handler) = dynamic {
        if method != "POST" {
            let body =
                json!({"error": {"message": "method not allowed", "type": "mock_method_error"}})
                    .to_string();
            let _ = MockResponse::status("405 Method Not Allowed", "application/json", body)
                .write_to(&mut socket)
                .await;
            return;
        }
        let body_res = parse_json_body(&raw);
        {
            let mut guard = state.lock().unwrap();
            guard.observed += 1;
            if record_requests {
                guard.requests.push(raw);
            }
        }
        notify.notify_waiters();
        match body_res {
            Ok(body) => match handler(path, headers, body).await {
                Some(reply) => reply,
                None => return,
            },
            Err(()) => unexpected_response("invalid JSON request body"),
        }
    } else {
        let reply = evaluate_script_step(&state, raw, &method, &path);
        notify.notify_waiters();
        reply
    };
    let _ = reply.write_to(&mut socket).await;
}

fn evaluate_script_step(
    state: &Arc<Mutex<ServerState>>,
    raw: Vec<u8>,
    method: &str,
    path: &str,
) -> MockResponse {
    let body_res = parse_json_body(&raw);
    let mut guard = state.lock().unwrap();
    let step_idx = guard.observed;
    guard.observed += 1;
    guard.requests.push(raw);
    if step_idx >= guard.steps.len() {
        let msg = format!(
            "unexpected extra request #{step_idx} (expected {} step(s))",
            guard.steps.len()
        );
        guard.errors.push(msg.clone());
        return unexpected_response(&msg);
    }
    let result = match body_res {
        Ok(body) => match guard.steps[step_idx].expect.check(method, path, &body) {
            Ok(()) => Ok(guard.steps[step_idx].response.to_mock_response(path, &body)),
            Err(reason) => Err(format!("step #{step_idx} mismatch: {reason}")),
        },
        Err(()) => Err(format!("step #{step_idx} invalid JSON request body")),
    };
    match result {
        Ok(reply) => reply,
        Err(msg) => {
            guard.errors.push(msg.clone());
            unexpected_response(&msg)
        }
    }
}

fn unexpected_response(message: &str) -> MockResponse {
    let body = json!({"error": {"message": message, "type": "mock_expectation_error"}}).to_string();
    MockResponse::status("400 Bad Request", "application/json", body)
}

/// Read the complete Content-Length request used by local provider fixtures.
pub async fn read_http_request(socket: &mut TcpStream) -> Vec<u8> {
    try_read_http_request(socket)
        .await
        .expect("request should read")
        .expect("request ended before its body")
}

async fn try_read_http_request(socket: &mut TcpStream) -> io::Result<Option<Vec<u8>>> {
    let mut request = Vec::new();
    let mut buffer = [0; 4096];
    loop {
        let count = socket.read(&mut buffer).await?;
        if count == 0 {
            return if request.is_empty() {
                Ok(None)
            } else {
                Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "request ended before its body",
                ))
            };
        }
        request.extend_from_slice(&buffer[..count]);
        if let Some(offset) = request.windows(4).position(|part| part == b"\r\n\r\n") {
            let headers = std::str::from_utf8(&request[..offset])
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
            let length: usize = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length").then_some(value)
                })
                .map(|v| v.trim().parse::<usize>())
                .transpose()
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?
                .unwrap_or(0);
            let total = offset
                .checked_add(4)
                .and_then(|n| n.checked_add(length))
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "content-length overflow")
                })?;
            if request.len() >= total {
                request.truncate(total);
                return Ok(Some(request));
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

fn parse_head(request: &[u8]) -> (String, String, BTreeMap<String, String>) {
    let offset = request
        .windows(4)
        .position(|part| part == b"\r\n\r\n")
        .unwrap_or(request.len());
    let head = std::str::from_utf8(&request[..offset]).unwrap_or("");
    let mut lines = head.split("\r\n");
    let first = lines.next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("").to_owned();
    let path = parts.next().unwrap_or("").to_owned();
    let mut headers = BTreeMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    (method, path, headers)
}

fn parse_json_body(request: &[u8]) -> Result<Value, ()> {
    let offset = request
        .windows(4)
        .position(|part| part == b"\r\n\r\n")
        .ok_or(())?
        + 4;
    serde_json::from_slice(&request[offset..]).map_err(|_| ())
}

#[cfg(test)]
#[path = "mock_tests.rs"]
mod tests;
