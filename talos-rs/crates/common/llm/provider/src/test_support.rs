//! Local model transport fixtures for adapter tests.
use crate::{ModelBlockDelta, ModelBlockStream, ModelBlockStreamEvent};
use talos_error::TalosError;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

pub async fn spawn_sse_server(body: String) -> String {
    spawn_sse_server_chunks(vec![body]).await
}

pub async fn spawn_sse_server_chunks(chunks: Vec<String>) -> String {
    spawn_response("200 OK", "text/event-stream", chunks).await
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

pub fn request_parts(request: &[u8]) -> (String, serde_json::Value) {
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

pub async fn spawn_response(
    status: &'static str,
    content_type: &'static str,
    chunks: Vec<String>,
) -> String {
    spawn_captured_response(status, content_type, chunks)
        .await
        .0
}

pub async fn spawn_captured_response(
    status: &'static str,
    content_type: &'static str,
    chunks: Vec<String>,
) -> (String, oneshot::Receiver<(String, serde_json::Value)>) {
    let content_length: usize = chunks.iter().map(|chunk| chunk.len()).sum();
    let retry_after = if status.starts_with("429") {
        "retry-after: 0\r\n"
    } else {
        ""
    };
    let headers = format!(
        "HTTP/1.1 {status}\r\ncontent-type: {content_type}\r\n{retry_after}content-length: {content_length}\r\nconnection: close\r\n\r\n"
    );
    spawn_http_exchange(std::iter::once(headers).chain(chunks).collect(), false).await
}

/// Capture before responding so stalled-body tests can inspect the admitted request.
pub async fn spawn_http_exchange(
    chunks: Vec<String>,
    wait_for_disconnect: bool,
) -> (String, oneshot::Receiver<(String, serde_json::Value)>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("test server should bind");
    let address = listener
        .local_addr()
        .expect("test server address should exist");
    let (captured, request) = oneshot::channel();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("request should arrive");
        let bytes = read_http_request(&mut socket).await;
        let _ = captured.send(request_parts(&bytes));
        for chunk in chunks {
            socket
                .write_all(chunk.as_bytes())
                .await
                .expect("response should write");
        }
        if wait_for_disconnect {
            // Keep the body open until the client times out, not until a competing timer fires.
            let _ = socket.read(&mut [0]).await;
        }
    });
    (format!("http://{address}"), request)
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

pub async fn assert_invalid_sse_json(open: impl AsyncFnOnce(String) -> ModelBlockStream) {
    let url = spawn_sse_server("data: {not-json}\n\n".into()).await;
    let err = collect_first_model_error(open(url).await).await;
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
