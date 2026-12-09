use super::*;
use std::sync::{Arc, Mutex};
use tokio::task::JoinHandle;

type Requests = Arc<Mutex<Vec<Vec<u8>>>>;

async fn gateway(statuses: Vec<u16>, body: &'static str) -> (String, Requests, JoinHandle<()>) {
    gateway_responses(
        statuses
            .into_iter()
            .map(|status| {
                (
                    status,
                    if status == 200 { body } else { "{}" }.to_owned(),
                    0,
                )
            })
            .collect(),
    )
    .await
}

// The extra declared bytes model a rejected response that is cut short.
async fn gateway_responses(
    responses: Vec<(u16, String, usize)>,
) -> (String, Requests, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let observed = requests.clone();
    let server = tokio::spawn(async move {
        for (status, payload, missing_bytes) in responses {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut bytes = Vec::new();
            let mut buffer = [0; 4096];
            loop {
                let count = socket.read(&mut buffer).await.unwrap();
                assert_ne!(count, 0);
                bytes.extend_from_slice(&buffer[..count]);
                if let Some(offset) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&bytes[..offset]);
                    let length: usize = headers
                        .lines()
                        .find_map(|line| {
                            line.to_ascii_lowercase()
                                .strip_prefix("content-length: ")?
                                .parse()
                                .ok()
                        })
                        .unwrap();
                    if bytes.len() >= offset + 4 + length {
                        break;
                    }
                }
            }
            observed.lock().unwrap().push(bytes);
            let reply = format!(
                "HTTP/1.1 {status} Test\r\ncontent-length: {}\r\nx-request-id: req-{status}\r\nretry-after: 0\r\nconnection: close\r\n\r\n{payload}",
                payload.len() + missing_bytes
            );
            socket.write_all(reply.as_bytes()).await.unwrap();
        }
    });
    (format!("http://{address}"), requests, server)
}

const RESPONSES_STREAM: &str = "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"delta\":\"recovered\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[]}}\n\n";

#[tokio::test]
async fn gateway_failures_recover_with_identical_stream_requests() {
    let (url, requests, server) = gateway(vec![502, 503, 200], RESPONSES_STREAM).await;
    let provider = OpenAIProvider::new(OpenAIConfig::new("test-key").with_base_url(url));
    let events = collect_model_events(
        provider
            .stream_model_blocks(ChatRequest::new_user("task", "test"))
            .await
            .unwrap(),
    )
    .await;
    assert!(events.iter().any(|event| matches!(event,
        ModelBlockStreamEvent::BlockDelta { delta: ModelBlockDelta::AssistantText { delta }, .. } if delta == "recovered")));
    let observed = requests.lock().unwrap();
    assert_eq!(observed.len(), 3);
    assert!(observed[0].starts_with(b"POST /responses "));
    assert!(observed.windows(2).all(|pair| pair[0] == pair[1]));
    server.abort();
}

#[tokio::test]
async fn gateway_timeout_recovery_applies_to_non_streaming_requests() {
    let body = r#"{"status":"completed","output":[{"type":"message","content":[{"type":"output_text","text":"recovered"}]}]}"#;
    let (url, requests, server) = gateway(vec![504, 200], body).await;
    let provider = OpenAIProvider::new(OpenAIConfig::new("test-key").with_base_url(url));
    let response = provider
        .chat(ChatRequest::new_user("task", "test"))
        .await
        .unwrap();
    assert_eq!(response.content, "recovered");
    let observed = requests.lock().unwrap();
    assert_eq!(observed.len(), 2);
    assert!(observed[0].starts_with(b"POST /responses "));
    server.abort();
}

#[tokio::test]
async fn exhausted_gateway_retries_keep_the_final_typed_error() {
    let (url, requests, server) =
        gateway(vec![502, 503, 502, 503, 502, 504, 200], RESPONSES_STREAM).await;
    let provider = OpenAIProvider::new(OpenAIConfig::new("test-key").with_base_url(url));
    let error = provider
        .stream_model_blocks(ChatRequest::new_user("task", "test"))
        .await
        .err()
        .unwrap();
    assert_eq!(error.error_code(), talos_error::ErrorCode::Timeout);
    assert!(error
        .diagnostic_message()
        .contains("upstream_request_id_sha256=aa5c3c30f3f346e2880b758543c045432a70bd94e0b4869073224d019b739336"));
    assert_eq!(requests.lock().unwrap().len(), 6);
    server.abort();
}

#[tokio::test]
async fn permanent_rejections_are_returned_without_gateway_retry() {
    for (status, expected) in [
        (400, talos_error::ErrorCode::InternalError),
        (401, talos_error::ErrorCode::ProviderUnavailable),
    ] {
        let (url, requests, server) = gateway(vec![status, 200], RESPONSES_STREAM).await;
        let provider = OpenAIProvider::new(OpenAIConfig::new("test-key").with_base_url(url));
        let error = provider
            .stream_model_blocks(ChatRequest::new_user("task", "test"))
            .await
            .err()
            .unwrap();
        assert_eq!(error.error_code(), expected);
        assert_eq!(requests.lock().unwrap().len(), 1);
        server.abort();
    }
}

#[tokio::test]
async fn rate_limit_rejection_retries_the_identical_request() {
    let (url, requests, server) = gateway_responses(vec![
        (429, r#"{"error":{"type":"rate_limit_error"}}"#.into(), 0),
        (200, RESPONSES_STREAM.into(), 0),
    ])
    .await;
    let provider = OpenAIProvider::new(OpenAIConfig::new("test-key").with_base_url(url));
    let events = collect_model_events(
        provider
            .stream_model_blocks(ChatRequest::new_user("task", "test"))
            .await
            .unwrap(),
    )
    .await;
    assert!(events.iter().any(|event| matches!(event, ModelBlockStreamEvent::BlockDelta { delta: ModelBlockDelta::AssistantText { delta }, .. } if delta == "recovered")));
    let observed = requests.lock().unwrap();
    assert_eq!(observed.len(), 2);
    assert_eq!(observed[0], observed[1]);
    server.abort();
}

#[tokio::test]
async fn accepted_stream_failure_is_not_replayed() {
    let partial = concat!(
        "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"id\":\"fc_1\",\"call_id\":\"call\",\"name\":\"shell\"}}\n\n",
        "data: {\"type\":\"error\",\"code\":\"server_overloaded\",\"message\":\"Overloaded\"}\n\n",
    );
    let (url, requests, server) = gateway(vec![200, 200], partial).await;
    let provider = OpenAIProvider::new(OpenAIConfig::new("test-key").with_base_url(url));
    let error = collect_first_model_error(
        provider
            .stream_model_blocks(ChatRequest::new_user("task", "test"))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(
        error.error_code(),
        talos_error::ErrorCode::ProviderUnavailable
    );
    assert_eq!(requests.lock().unwrap().len(), 1);
    server.abort();
}

#[tokio::test]
async fn transient_http_rejections_retry_despite_large_or_unreadable_bodies() {
    let (url, requests, server) = gateway_responses(vec![
        (503, "x".repeat(8192), 0),
        (500, "{".into(), 64),
        (
            200,
            r#"{"status":"completed","output_text":"recovered"}"#.into(),
            0,
        ),
    ])
    .await;
    let provider = OpenAIProvider::new(OpenAIConfig::new("test-key").with_base_url(url));
    let response = provider
        .chat(ChatRequest::new_user("task", "test"))
        .await
        .unwrap();
    assert_eq!(response.content, "recovered");
    let observed = requests.lock().unwrap();
    assert_eq!(observed.len(), 3);
    assert!(observed.windows(2).all(|pair| pair[0] == pair[1]));
    server.abort();
}

#[tokio::test]
async fn accepted_responses_preserve_explicit_terminal_status_over_error_fields() {
    use talos_error::ErrorCode;
    for (body, expected_code, expected_status) in [
        (
            r#"{"status":"failed","error":{"code":"insufficient_quota"}}"#,
            ErrorCode::UsageLimitExceeded,
            "failed",
        ),
        (
            r#"{"status":"cancelled","error":{"code":"insufficient_quota"}}"#,
            ErrorCode::Cancelled,
            "cancelled",
        ),
    ] {
        let (url, requests, server) = gateway(vec![200], body).await;
        let provider = OpenAIProvider::new(OpenAIConfig::new("test-key").with_base_url(url));
        let error = provider
            .chat(ChatRequest::new_user("task", "test"))
            .await
            .unwrap_err();
        assert_eq!(error.error_code(), expected_code);
        assert!(error
            .diagnostic_message()
            .contains(&format!("upstream_status={expected_status}")));
        assert_eq!(requests.lock().unwrap().len(), 1);
        server.await.unwrap();
    }
    let body = r#"{"status":"incomplete","incomplete_details":{"reason":"max_output_tokens"},"error":{"code":"insufficient_quota"}}"#;
    let (url, _, server) = gateway(vec![200], body).await;
    let provider = OpenAIProvider::new(OpenAIConfig::new("test-key").with_base_url(url));
    let response = provider
        .chat(ChatRequest::new_user("task", "test"))
        .await
        .unwrap();
    assert_eq!(response.finish_reason.as_deref(), Some("length"));
    server.await.unwrap();
}

#[tokio::test]
async fn billing_and_ambiguous_429_rejections_do_not_wait_for_retry() {
    use talos_error::ErrorCode;
    for (status, body, expected, detail) in [
        (402, r#"{"error":{"code":402,"message":"Insufficient credits."}}"#.to_owned(), ErrorCode::UsageLimitExceeded, Some("Insufficient credits.")),
        (429, r#"{"error":{"code":"billing_not_active","type":"rate_limit_error","message":"Activate billing."}}"#.to_owned(), ErrorCode::UsageLimitExceeded, Some("Activate billing.")),
        (429, r#"{"error":{"type":"quota_exceeded","message":"Quota depleted."}}"#.to_owned(), ErrorCode::UsageLimitExceeded, Some("Quota depleted.")),
        (429, r#"{"error":{"type":"rate_limit_error"}}"#.to_owned() + &" ".repeat(8192), ErrorCode::UsageLimitExceeded, None),
        (429, "{}".to_owned(), ErrorCode::UsageLimitExceeded, None),
        (429, r#"{"error":{"type":"rate_limit_error","message":"Spending limit reached.","details":{"error_code":"enforced_spend_limit_reached"}}}"#.to_owned(), ErrorCode::UsageLimitExceeded, Some("Spending limit reached.")),
        (402, r#"{"error":{"code":402,"message":"Wait for concurrent requests.","metadata":{"limit_source":"openrouter_in_flight_budget","reason":"in_flight_budget_exhausted"}}}"#.to_owned(), ErrorCode::ProviderUnavailable, Some("Wait for concurrent requests.")),
    ] {
        let (url, requests, server) = gateway_responses(vec![
            (status, body, 0),
            (200, r#"{"status":"completed","output_text":"unexpected retry"}"#.into(), 0),
        ]).await;
        let provider = OpenAIProvider::new(OpenAIConfig::new("test-key").with_base_url(url));
        let error = provider.chat(ChatRequest::new_user("task", "test")).await.unwrap_err();
        assert_eq!(error.error_code(), expected);
        if expected == ErrorCode::ProviderUnavailable {
            assert!(!error.to_api_error().message.contains("check billing"));
        }
        if let Some(detail) = detail {
            assert!(error.to_api_error().message.contains(detail));
        }
        assert_eq!(requests.lock().unwrap().len(), 1);
        server.abort();
    }
}
