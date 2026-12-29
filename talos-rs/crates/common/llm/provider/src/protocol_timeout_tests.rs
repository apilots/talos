use super::*;
use crate::test_support::{
    capture_logs, read_http_request as read_request, MockHttpServer, MockResponse,
};
use crate::{http::ProviderHttpClients, ModelBlockStreamEvent, ProviderHttpTimeouts};
use serde_json::json;
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

async fn server(status: &'static str, chunks: Vec<(Duration, String)>) -> (String, MockHttpServer) {
    let reply = MockResponse::status(status, "text/event-stream", "")
        .with_header("x-request-id", "test-123")
        .with_chunks(chunks);
    let mock = MockHttpServer::start(vec![reply]).await;
    (mock.url_with_path("v1"), mock)
}

fn connection_with(
    name: &str,
    protocol: LlmProtocol,
    url: &str,
    timeouts: ProviderHttpTimeouts,
) -> ProtocolProvider {
    let config = serde_json::from_value(
        json!({"base_url":url,"api_key":"fixture-key","http_timeouts":timeouts,"models":[{"id":"opaque"}]}),
    )
    .unwrap();
    ProtocolProvider::new(name, protocol, &config, "opaque").unwrap()
}

fn connection(url: &str, timeouts: ProviderHttpTimeouts) -> ProtocolProvider {
    connection_with("test-connection", LlmProtocol::Chat, url, timeouts)
}

#[track_caller]
fn assert_stream_failure_log(
    raw: &str,
    url: &str,
    provider: &str,
    wire_protocol: &str,
    request_id: &str,
    received_bytes: usize,
) {
    let failures = raw
        .lines()
        .map(|s| serde_json::from_str::<Value>(s).unwrap()["fields"].clone())
        .filter(|v| v["event"] == "stream_failure")
        .collect::<Vec<_>>();
    assert_eq!(failures.len(), 1, "{wire_protocol}: {raw}");
    let fields = &failures[0];
    for (key, expected) in [
        ("provider", json!(provider)),
        ("model", json!("opaque")),
        ("protocol", json!(wire_protocol)),
        ("upstream_request_id", json!(request_id)),
        ("http_status", json!(200)),
        ("received_bytes", json!(received_bytes)),
        ("stream_idle_secs", json!(1)),
        ("stream_total_secs", json!(3)),
        ("failure", json!("timeout")),
        ("will_retry", json!(false)),
    ] {
        assert_eq!(fields[key], expected, "{key}");
    }
    let elapsed = fields["elapsed_ms"].as_u64().unwrap();
    let headers = fields["response_headers_ms"].as_u64().unwrap();
    let idle = fields["idle_ms"].as_u64().unwrap();
    assert!(idle >= 1000);
    let last_progress = if received_bytes == 0 {
        assert!(fields["first_byte_ms"].is_null());
        assert!(fields["last_byte_ms"].is_null());
        headers
    } else {
        let first = fields["first_byte_ms"].as_u64().unwrap();
        let last = fields["last_byte_ms"].as_u64().unwrap();
        assert!(headers <= first && first <= last);
        last
    };
    assert!(last_progress <= elapsed);
    assert!(idle.abs_diff(elapsed - last_progress) <= 1);
    assert!(!raw.contains(url));
    assert!(!raw.contains("fixture-key") && !raw.contains("fixture-prompt"));
}

fn short_timeouts() -> ProviderHttpTimeouts {
    ProviderHttpTimeouts {
        connect_secs: 1,
        response_secs: 1,
        stream_idle_secs: 1,
        stream_total_secs: 3,
    }
}

#[tokio::test(flavor = "current_thread")]
async fn idle_failure_logs_received_bytes_deadlines_and_request_identity() {
    let (log, _guard) = capture_logs();
    for heartbeat in [": received heartbeat\n\n", ""] {
        log.clear();
        let (url, _server) = server(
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
        let raw = log.take_string();
        assert_stream_failure_log(
            &raw,
            &url,
            "test-connection",
            "chat",
            "test-123",
            heartbeat.len(),
        );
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
    server.finish().await;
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
        task.finish().await;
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
    server.finish().await;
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
        let (url, _server) = server(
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
    }
}

#[tokio::test]
async fn heartbeat_activity_does_not_extend_stream_total() {
    let (url, _server) = server(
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
}

#[tokio::test]
async fn response_body_timeout_remains_typed_and_malformed_sse_is_distinct() {
    let (url, _server) = server("200 OK", vec![(Duration::from_secs(2), "{}".into())]).await;
    assert_eq!(
        connection(&url, short_timeouts())
            .chat(ChatRequest::new_user("hello", "opaque"))
            .await
            .unwrap_err()
            .error_code(),
        ErrorCode::Timeout
    );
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
    task.finish().await;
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
        task.finish().await;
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
    let ok =
        r#"{"model":"opaque","choices":[{"message":{"role":"assistant","content":"recovered"}}]}"#;
    let server = MockHttpServer::start(vec![
        MockResponse::status("503 Unavailable", "application/json", ""),
        MockResponse::json(ok),
    ])
    .await;
    let reply = connection(&server.url(), short_timeouts())
        .chat(ChatRequest::new_user("hello", "opaque"))
        .await
        .unwrap();
    assert_eq!(reply.content, "recovered");
    let raw = server.raw_requests();
    assert_eq!(raw.len(), 2);
    assert_eq!(raw[0], raw[1]);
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
    // Port zero cannot be a listening TCP endpoint.
    let url = "http://127.0.0.1:0";
    let request = || ChatRequest::new_user("fixture-private-prompt", "opaque");
    let error = connection(url, short_timeouts())
        .chat(request())
        .await
        .unwrap_err();
    assert_eq!(error.error_code(), ErrorCode::InternalError);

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
        task.finish().await;
    }

    let raw = log.take_string();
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
    assert!(log.is_empty());
    ProviderHttpClients::new(
        reqwest::Client::builder,
        None,
        crate::http::TlsVerification::Insecure {
            provider: "test-connection",
        },
    )
    .unwrap();
    let output = log.take_string();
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
    task.finish().await;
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
        let provider = connection_with("test-connection", protocol, &url, short_timeouts());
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
        task.finish().await;
    }
}

#[tokio::test(flavor = "current_thread")]
async fn stream_telemetry_reports_stalls_for_trace_headers_and_leaves_success_unreported() {
    let (log, _guard) = capture_logs();
    for (protocol, wire_protocol, request_id_header, done) in [
        (
            LlmProtocol::Chat,
            "chat",
            "x-ds-trace-id",
            "data: [DONE]\n\n",
        ),
        (
            LlmProtocol::Messages,
            "messages",
            "request-id",
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
        ),
    ] {
        for (body, stalled) in [("", true), ("data: {\"incomplete\":", true), (done, false)] {
            log.clear();
            let mut reply = MockResponse::sse(body).with_header(request_id_header, "fixture-123");
            if stalled {
                reply = reply.wait_for_disconnect();
            }
            let server = MockHttpServer::start(vec![reply]).await;
            let base_url = server.url();
            let provider = connection_with("deepseek", protocol, &base_url, short_timeouts());
            let mut request = ChatRequest::new_user("fixture-prompt", "opaque");
            request.tools = Some(vec![crate::ToolDefinition::new("echo", "Echo", None)]);
            let mut stream = provider.stream_model_blocks(request).await.unwrap();
            let event = stream.next().await.unwrap();
            if stalled {
                assert_eq!(event.unwrap_err().error_code(), ErrorCode::Timeout);
            } else {
                assert!(matches!(event.unwrap(), ModelBlockStreamEvent::Done { .. }));
            }
            assert!(stream.next().await.is_none());
            assert_eq!(server.requests()[0].1["model"], "opaque");

            let raw = log.take_string();
            if stalled {
                assert_stream_failure_log(
                    &raw,
                    &base_url,
                    "deepseek",
                    wire_protocol,
                    "fixture-123",
                    body.len(),
                );
            } else {
                assert!(!raw.contains("stream_failure"), "{wire_protocol}: {raw}");
                // This fixture sends [DONE] without a finish reason.
                if protocol == LlmProtocol::Chat {
                    let entry: Value = serde_json::from_str(raw.trim()).unwrap();
                    assert_eq!(entry["fields"]["tool_definitions"], 1);
                }
            }
        }
    }
}
