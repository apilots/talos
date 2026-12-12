use super::*;
use crate::{http::ProviderHttpClients, ModelBlockStreamEvent, ProviderHttpTimeouts};
use serde_json::json;
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

async fn read_request(socket: &mut TcpStream) -> Vec<u8> {
    let mut request = Vec::new();
    loop {
        let mut bytes = [0; 4096];
        let n = socket.read(&mut bytes).await.unwrap();
        assert!(n > 0);
        request.extend_from_slice(&bytes[..n]);
        if let Some(start) = request.windows(4).position(|b| b == b"\r\n\r\n") {
            let header = String::from_utf8_lossy(&request[..start]);
            let length: usize = header
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|s| s.trim().parse().unwrap())
                })
                .unwrap();
            if request.len() >= start + 4 + length {
                return request;
            }
        }
    }
}

async fn server(
    status: &str,
    chunks: Vec<(Duration, String)>,
) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let status = status.to_owned();
    let task = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        read_request(&mut socket).await;
        socket.write_all(format!("HTTP/1.1 {status}\r\ncontent-type: text/event-stream\r\nx-request-id: test-123\r\nconnection: close\r\n\r\n").as_bytes()).await.unwrap();
        for (delay, body) in chunks {
            tokio::time::sleep(delay).await;
            if socket.write_all(body.as_bytes()).await.is_err() {
                return;
            }
        }
    });
    (url, task)
}

fn connection(url: &str, timeouts: ProviderHttpTimeouts) -> ProtocolProvider {
    let config = serde_json::from_value(
        json!({"base_url":url,"http_timeouts":timeouts,"models":[{"id":"opaque"}]}),
    )
    .unwrap();
    let mut provider =
        ProtocolProvider::new("test-connection", LlmProtocol::Chat, &config, "opaque").unwrap();
    // Loopback fixtures must not route connection failures through an ambient system proxy.
    provider.clients = ProviderHttpClients::new(
        || reqwest::Client::builder().no_proxy(),
        Some(&timeouts),
        crate::http::TlsVerification::Verify,
    )
    .unwrap();
    provider
}

fn short_timeouts() -> ProviderHttpTimeouts {
    ProviderHttpTimeouts {
        connect_secs: 1,
        response_secs: 1,
        stream_idle_secs: 1,
        stream_total_secs: 3,
    }
}

#[derive(Clone, Default)]
struct LogBytes(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for LogBytes {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn capture_logs() -> (LogBytes, tracing::subscriber::DefaultGuard) {
    let log = LogBytes::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .json()
        .with_writer(move || writer.clone())
        .finish();
    (log, tracing::subscriber::set_default(subscriber))
}

#[tokio::test(flavor = "current_thread")]
async fn idle_failure_logs_received_bytes_deadlines_and_request_identity() {
    let (log, _guard) = capture_logs();
    for heartbeat in [": received heartbeat\n\n", ""] {
        log.0.lock().unwrap().clear();
        let (url, server) = server(
            "200 OK",
            vec![
                (Duration::ZERO, heartbeat.into()),
                (Duration::from_secs(2), ": late\n\n".into()),
            ],
        )
        .await;
        let provider = connection(&url, short_timeouts());
        let mut stream = provider
            .stream_model_blocks(ChatRequest::new_user("hello", "opaque"))
            .await
            .unwrap();
        assert_eq!(
            stream.next().await.unwrap().unwrap_err().error_code(),
            ErrorCode::Timeout
        );
        server.abort();
        let raw = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
        let records = raw
            .lines()
            .map(|s| serde_json::from_str::<Value>(s).unwrap())
            .filter(|v| v["fields"]["event"] == "stream_failure")
            .collect::<Vec<_>>();
        assert_eq!(records.len(), 1, "{raw}");
        let fields = &records[0]["fields"];
        for (key, expected) in [
            ("provider", json!("test-connection")),
            ("model", json!("opaque")),
            ("protocol", json!("chat")),
            ("upstream_request_id", json!("test-123")),
            ("http_status", json!(200)),
            ("received_bytes", json!(heartbeat.len())),
            ("stream_idle_secs", json!(1)),
            ("stream_total_secs", json!(3)),
            ("failure", json!("timeout")),
            ("will_retry", json!(false)),
        ] {
            assert_eq!(fields[key], expected, "{key}");
        }
        assert!(fields["idle_ms"].as_u64().unwrap() >= 1000);
        if heartbeat.is_empty() {
            assert!(fields["first_byte_ms"].is_null());
            assert!(fields["last_byte_ms"].is_null());
        } else {
            assert!(
                fields["first_byte_ms"].as_u64().unwrap()
                    <= fields["last_byte_ms"].as_u64().unwrap()
            );
        }
        assert!(!raw.contains(&url));
    }
}

#[tokio::test]
async fn bounded_consumer_backpressure_does_not_spend_the_read_idle_budget() {
    let delta = "data: {\"choices\":[{\"delta\":{\"content\":\"chunk\"}}]}\n\n";
    // More than the channel capacity blocks the decoder while the consumer pauses.
    let body = format!("{}data: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\n\ndata: [DONE]\n\n", delta.repeat(200));
    let (url, server) = server("200 OK", vec![(Duration::ZERO, body)]).await;
    let mut timeouts = short_timeouts();
    timeouts.stream_total_secs = 10;
    let provider = connection(&url, timeouts);
    let mut stream = provider
        .stream_model_blocks(ChatRequest::new_user("hello", "opaque"))
        .await
        .unwrap();
    stream.next().await.unwrap().unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let mut done = false;
    while let Some(event) = stream.next().await {
        done |= matches!(event.unwrap(), ModelBlockStreamEvent::Done { .. });
    }
    assert!(done);
    server.await.unwrap();
}

#[tokio::test]
async fn omitted_policy_uses_shared_deadlines_for_both_response_modes() {
    // A legacy adapter builder must not impose its total timeout on streaming.
    let clients = ProviderHttpClients::new(
        || reqwest::Client::builder().timeout(Duration::from_millis(1)),
        None,
        crate::http::TlsVerification::Verify,
    )
    .unwrap();
    for stream in [false, true] {
        let (url, task) = server(
            "200 OK",
            vec![(Duration::from_millis(30), r#""OK""#.into())],
        )
        .await;
        let body = clients
            .post_json(
                url,
                reqwest::header::HeaderMap::new(),
                &serde_json::json!({}),
                crate::http::ModelHttpContext {
                    provider: "mock",
                    model: "model",
                    protocol: LlmProtocol::Chat,
                    stream,
                },
            )
            .send_accepted("mock")
            .await
            .unwrap()
            .json::<String>("HTTP fixture")
            .await
            .unwrap();
        assert_eq!(body, "OK");
        task.await.unwrap();
    }
}

#[tokio::test]
async fn progressing_stream_outlives_nonstream_total_and_preserves_tool_identity() {
    let delta = "data: {\"choices\":[{\"delta\":{\"content\":\"OK\"}}]}\n\n";
    let (url, server) = server("200 OK", vec![
        (Duration::from_millis(400), ": heartbeat\n\n".into()),
        (Duration::from_millis(400), delta.into()),
        (Duration::from_millis(400), "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call-1\",\"function\":{\"name\":\"echo\",\"arguments\":\"{}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n".into()),
    ]).await;
    let provider = connection(&url, short_timeouts());
    let mut stream = provider
        .stream_model_blocks(ChatRequest::new_user("hello", "opaque"))
        .await
        .unwrap();
    let mut tool = false;
    let mut done = false;
    while let Some(event) = stream.next().await {
        match event.unwrap() {
            ModelBlockStreamEvent::BlockStarted(block) if block.tool_call.is_some() => {
                assert_eq!(block.tool_call.unwrap().call_id.as_deref(), Some("call-1"));
                tool = true;
            }
            ModelBlockStreamEvent::Done { .. } => done = true,
            _ => {}
        }
    }
    assert!(tool && done);
    server.await.unwrap();
}

#[tokio::test]
async fn idle_stream_timeout_is_typed_in_both_stream_apis() {
    for (protocol, blocks) in [
        (LlmProtocol::Chat, false),
        (LlmProtocol::Chat, true),
        (LlmProtocol::Messages, false),
        (LlmProtocol::Messages, true),
        (LlmProtocol::Responses, false),
        (LlmProtocol::Responses, true),
    ] {
        let (url, server) = server(
            "200 OK",
            vec![(Duration::from_secs(2), ": late\n\n".into())],
        )
        .await;
        let mut provider = connection(&url, short_timeouts());
        provider.protocol = protocol;
        let error = if blocks {
            provider
                .stream_model_blocks(ChatRequest::new_user("hello", "opaque"))
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap_err()
        } else {
            provider
                .stream(ChatRequest::new_user("hello", "opaque"))
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap_err()
        };
        assert_eq!(error.error_code(), ErrorCode::Timeout);
        assert!(error.to_api_error().message.contains("timed out"));
        server.abort();
    }
}

#[tokio::test]
async fn heartbeat_activity_does_not_extend_stream_total() {
    let (url, server) = server(
        "200 OK",
        vec![(Duration::from_millis(200), ": heartbeat\n\n".into()); 20],
    )
    .await;
    let mut timeouts = short_timeouts();
    timeouts.stream_total_secs = 1;
    let provider = connection(&url, timeouts);
    let mut stream = provider
        .stream_model_blocks(ChatRequest::new_user("hello", "opaque"))
        .await
        .unwrap();
    assert_eq!(
        stream.next().await.unwrap().unwrap_err().error_code(),
        ErrorCode::Timeout
    );
    server.abort();
}

#[tokio::test]
async fn response_body_timeout_remains_typed_and_malformed_sse_is_distinct() {
    let (url, server) = server("200 OK", vec![(Duration::from_secs(2), "{}".into())]).await;
    assert_eq!(
        connection(&url, short_timeouts())
            .chat(ChatRequest::new_user("hello", "opaque"))
            .await
            .unwrap_err()
            .error_code(),
        ErrorCode::Timeout
    );
    server.abort();
    let (url, task) = self::server(
        "200 OK",
        vec![(Duration::ZERO, "data: not-json\n\n".into())],
    )
    .await;
    let mut stream = connection(&url, short_timeouts())
        .stream(ChatRequest::new_user("hello", "opaque"))
        .await
        .unwrap();
    assert_eq!(
        stream.next().await.unwrap().unwrap_err().error_code(),
        ErrorCode::InternalError
    );
    task.await.unwrap();
}

#[tokio::test]
async fn http_rejections_classify_codes_and_show_bounded_remote_messages() {
    for (body, code, exposed) in [
        (json!({"error":{"code":"context_length_exceeded","message":"secret-body","param":"messages"}}).to_string(), ErrorCode::ContextWindowExceeded, true),
        (json!({"error":{"type":"invalid_request_error","param":"reasoning_effort","message":"secret-body"}}).to_string(), ErrorCode::InternalError, true),
        (json!({"error": null, "message": "secret-body"}).to_string(), ErrorCode::InternalError, true),
        ("<html>secret-body</html>".repeat(400), ErrorCode::InternalError, false),
    ] {
        let (url, task) = server("400 Bad Request", vec![(Duration::ZERO, body)]).await;
        let error = connection(&url, short_timeouts()).chat(ChatRequest::new_user("hello", "opaque")).await.unwrap_err();
        assert_eq!(error.error_code(), code);
        assert!(error.to_api_error().message.contains("HTTP 400"));
        assert!(!error.to_api_error().message.contains("stream"));
        let diagnostic = format!("{error:?}");
        assert_eq!(error.to_api_error().message.contains("secret-body"), exposed);
        assert!(error.diagnostic_message().matches("upstream_type=").count() <= 1);
        assert!(error.to_api_error().message.chars().count() < 2200);
        assert!(!diagnostic.contains(&url));
        task.await.unwrap();
    }
}

#[tokio::test]
async fn dropping_the_consumer_closes_an_idle_upstream_without_waiting_for_timeout() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        read_request(&mut socket).await;
        socket
            .write_all(
                b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n",
            )
            .await
            .unwrap();
        let mut byte = [0; 1];
        assert_eq!(socket.read(&mut byte).await.unwrap(), 0);
    });
    let provider = connection(&url, ProviderHttpTimeouts::default());
    let stream = provider
        .stream_model_blocks(ChatRequest::new_user("hello", "opaque"))
        .await
        .unwrap();
    drop(stream);
    tokio::time::timeout(Duration::from_secs(1), task)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn configured_chat_recovers_after_gateway_rejection() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let gateway = tokio::spawn(async move {
        let (mut first, _) = listener.accept().await.unwrap();
        let rejected = read_request(&mut first).await;
        first
            .write_all(
                b"HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await
            .unwrap();
        let (mut second, _) = listener.accept().await.unwrap();
        assert_eq!(read_request(&mut second).await, rejected);
        second.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{\"model\":\"opaque\",\"choices\":[{\"message\":{\"role\":\"assistant\",\"content\":\"recovered\"}}]}").await.unwrap();
    });
    let reply = connection(&url, short_timeouts())
        .chat(ChatRequest::new_user("hello", "opaque"))
        .await
        .unwrap();
    assert_eq!(reply.content, "recovered");
    gateway.await.unwrap();
}

#[tokio::test]
async fn waiting_for_response_headers_is_bounded_and_classified() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        read_request(&mut socket).await;
        tokio::time::sleep(Duration::from_secs(3)).await;
    });
    let error = connection(&url, short_timeouts())
        .stream(ChatRequest::new_user("hello", "opaque"))
        .await
        .err()
        .unwrap();
    assert_eq!(error.error_code(), ErrorCode::Timeout);
    task.abort();
}

#[tokio::test(flavor = "current_thread")]
async fn model_http_classifies_connection_and_status_without_logging_json_decode() {
    let (log, _guard) = capture_logs();
    // Use a closed real port: some HTTP stacks interpret port zero as an HTTP endpoint.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let request = || ChatRequest::new_user("fixture-private-prompt", "opaque");
    let error = connection(&url, short_timeouts())
        .chat(request())
        .await
        .unwrap_err();
    assert_eq!(error.error_code(), ErrorCode::InternalError, "{error:?}");

    for (status, expected) in [
        ("429 Too Many Requests", ErrorCode::UsageLimitExceeded),
        ("403 Forbidden", ErrorCode::ProviderUnavailable),
        ("200 OK", ErrorCode::InternalError),
    ] {
        let body = if status.starts_with("429") {
            r#"{"error":{"code":"insufficient_quota","message":"fixture-private-body"}}"#
        } else {
            r#"{"choices":"fixture-private-body"}"#
        };
        let (url, task) = server(status, vec![(Duration::ZERO, body.into())]).await;
        let error = connection(&url, short_timeouts())
            .chat(request())
            .await
            .unwrap_err();
        assert_eq!(error.error_code(), expected);
        if status == "200 OK" {
            assert_eq!(
                error.to_api_error().message,
                "Chat protocol response decoding failed; technical details were withheld."
            );
            let context = error.diagnostic_message();
            assert!(context.contains("provider=test-connection model=opaque"));
            assert!(context.contains("json_category=Data json_line=1 json_column="));
            assert!(!context.contains("fixture-private-body"));
            assert!(std::error::Error::source(&error).is_none());
        }
        task.await.unwrap();
    }

    let raw = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    let fields = raw
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|record| record["target"] == "talos_llm_provider::http")
        .map(|mut record| record["fields"].take())
        .collect::<Vec<_>>();
    assert_eq!(fields.len(), 3, "{raw}");
    assert_eq!(fields[0]["event"], "transport_failure");
    assert_eq!(fields[0]["phase"], "send");
    assert_eq!(fields[0]["failure"], "connection");
    assert!(fields[0]["upstream_request_id"].is_null());
    for (record, status) in fields[1..].iter().zip([429, 403]) {
        assert_eq!(record["event"], "http_rejection");
        assert_eq!(record["http_status"], status);
        assert_eq!(record["upstream_request_id"], "test-123");
        assert_eq!(record["will_retry"], false);
    }
    assert!(!raw.contains("127.0.0.1") && !raw.contains("fixture-private-"));
}

#[test]
fn disabling_tls_verification_emits_provider_warning() {
    let (log, _guard) = capture_logs();
    ProviderHttpClients::new(
        reqwest::Client::builder,
        None,
        crate::http::TlsVerification::Verify,
    )
    .unwrap();
    assert!(log.0.lock().unwrap().is_empty());
    ProviderHttpClients::new(
        reqwest::Client::builder,
        None,
        crate::http::TlsVerification::Insecure {
            provider: "test-connection",
        },
    )
    .unwrap();
    let output = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    assert!(
        output.contains("TLS certificate and hostname verification disabled"),
        "{output}"
    );
    assert!(output.contains("test-connection"), "{output}");
}

#[tokio::test]
async fn exhausted_quota_is_not_retried_and_keeps_safe_error_details() {
    let (url, task) = server(
        "429 Too Many Requests",
        vec![(
            Duration::ZERO,
            r#"{"error":{"code":"unknown_code","type":"insufficient_quota","message":"secret response"}}"#.into(),
        )],
    )
    .await;
    let error = tokio::time::timeout(
        Duration::from_secs(2),
        connection(&url, short_timeouts()).chat(ChatRequest::new_user("hello", "opaque")),
    )
    .await
    .unwrap()
    .unwrap_err();
    assert_eq!(error.error_code(), ErrorCode::UsageLimitExceeded);
    assert!(error
        .diagnostic_message()
        .contains("upstream_type=insufficient_quota"));
    assert!(error.to_api_error().message.contains("quota or credits"));
    assert!(!error.diagnostic_message().contains("secret response"));
    task.await.unwrap();
}

#[tokio::test]
async fn accepted_json_error_reaches_the_client() {
    let body = r#"{"error":{"type":"insufficient_quota","message":"Add credits to continue."}}"#;
    for protocol in [
        LlmProtocol::Chat,
        LlmProtocol::Messages,
        LlmProtocol::Responses,
    ] {
        let (url, task) = server("200 OK", vec![(Duration::ZERO, body.into())]).await;
        let config = serde_json::from_value(
            json!({"base_url": url, "http_timeouts": short_timeouts(), "models": [{"id":"opaque"}]}),
        )
        .unwrap();
        let provider =
            ProtocolProvider::new("test-connection", protocol, &config, "opaque").unwrap();
        let error = provider
            .chat(ChatRequest::new_user("hello", "opaque"))
            .await
            .unwrap_err();
        assert_eq!(
            error.error_code(),
            ErrorCode::UsageLimitExceeded,
            "{protocol:?}"
        );
        assert!(error
            .to_api_error()
            .message
            .contains("Add credits to continue."));
        task.await.unwrap();
    }
}
