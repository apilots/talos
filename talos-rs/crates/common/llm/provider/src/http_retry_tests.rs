use super::*;
use crate::test_support::{
    collect_first_model_error, collect_model_events, MockHttpServer, MockResponse,
};
use crate::{ChatRequest, LlmProvider, ModelBlockDelta, ModelBlockStreamEvent, ProtocolProvider};
use serde_json::json;
use talos_types::ProviderConfig;

const RESPONSES_STREAM: &str = "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"delta\":\"recovered\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[]}}\n\n";

fn test_provider(url: &str) -> ProtocolProvider {
    let config: ProviderConfig = serde_json::from_value(json!({
        "base_url": url, "api_key": "test-key", "models": [{"id": "test"}]
    }))
    .unwrap();
    ProtocolProvider::new("test-gateway", LlmProtocol::Responses, &config, "test").unwrap()
}

fn gateway_replies(
    responses: Vec<(u16, String, usize)>,
    immediate_retries: bool,
) -> Vec<MockResponse> {
    responses
        .into_iter()
        .map(|(status, body, missing_bytes)| {
            let status_line = match status {
                200 => "200 OK",
                400 => "400 Bad Request",
                401 => "401 Unauthorized",
                402 => "402 Payment Required",
                429 => "429 Too Many Requests",
                500 => "500 Internal Server Error",
                502 => "502 Bad Gateway",
                503 => "503 Service Unavailable",
                504 => "504 Gateway Timeout",
                _ => "500 Test",
            };
            let mut reply = MockResponse::status(status_line, "application/json", body)
                .with_header("x-request-id", format!("req-{status}"))
                .with_missing_bytes(missing_bytes);
            if immediate_retries && status != 200 {
                reply = reply.with_header("retry-after", "0");
            }
            reply
        })
        .collect()
}

#[test]
fn retry_after_respects_server_delay_and_never_shortens_long_delays() {
    for (value, expected) in [
        (None, Some(Duration::from_secs(5))),
        (Some("0"), Some(Duration::from_millis(100))),
        (Some("12"), Some(Duration::from_secs(12))),
        (Some("61"), None),
        (Some("invalid"), None),
        (
            Some("Wed, 21 Oct 2015 07:28:00 GMT"),
            Some(Duration::from_millis(100)),
        ),
        (Some("Wed, 21 Oct 2099 07:28:00 GMT"), None),
    ] {
        let mut builder = ::http::Response::builder();
        if let Some(value) = value {
            builder = builder.header("retry-after", value);
        }
        assert_eq!(
            retry_after(&Response::from(builder.body("").unwrap())),
            expected
        );
    }
}

#[tokio::test]
async fn gateway_failures_and_rate_limits_recover_with_identical_requests() {
    for (replies, immediate) in [
        (
            vec![
                (502, "{}".into(), 0),
                (503, "{}".into(), 0),
                (200, RESPONSES_STREAM.into(), 0),
            ],
            false,
        ),
        (
            vec![
                (429, r#"{"error":{"type":"rate_limit_error"}}"#.into(), 0),
                (200, RESPONSES_STREAM.into(), 0),
            ],
            true,
        ),
    ] {
        let expected_attempts = replies.len();
        let server = MockHttpServer::start(gateway_replies(replies, immediate)).await;
        let events = collect_model_events(
            test_provider(&server.url())
                .stream_model_blocks(ChatRequest::new_user("task", "test"))
                .await
                .unwrap(),
        )
        .await;
        assert!(events.iter().any(|event| matches!(
            event,
            ModelBlockStreamEvent::BlockDelta { delta: ModelBlockDelta::AssistantText { delta }, .. }
                if delta == "recovered"
        )));
        let observed = server.raw_requests();
        assert_eq!(observed.len(), expected_attempts);
        assert!(observed[0].starts_with(b"POST /responses "));
        assert!(observed.windows(2).all(|pair| pair[0] == pair[1]));
    }

    for (replies, immediate, timeout_ms) in [
        (
            vec![(504, "{}".into(), 0), (200, r#"{"status":"completed","output":[{"type":"message","content":[{"type":"output_text","text":"recovered"}]}]}"#.into(), 0)],
            false,
            None,
        ),
        (
            vec![(503, "x".repeat(8192), 0), (500, "{".into(), 64), (200, r#"{"status":"completed","output_text":"recovered"}"#.into(), 0)],
            true,
            Some(1500_u64),
        ),
    ] {
        let expected_attempts = replies.len();
        let server = MockHttpServer::start(gateway_replies(replies, immediate)).await;
        let provider = test_provider(&server.url());
        let call = provider.chat(ChatRequest::new_user("task", "test"));
        let response = match timeout_ms {
            Some(ms) => tokio::time::timeout(Duration::from_millis(ms), call)
                .await
                .expect("retry must not wait for the stalled rejection body")
                .unwrap(),
            None => call.await.unwrap(),
        };
        assert_eq!(response.content, "recovered");
        let observed = server.raw_requests();
        assert_eq!(observed.len(), expected_attempts);
        assert!(observed[0].starts_with(b"POST /responses "));
        assert!(observed.windows(2).all(|pair| pair[0] == pair[1]));
    }
}

#[tokio::test]
async fn exhausted_and_permanent_rejections_keep_final_typed_error_and_retry_bounds() {
    let exhausted = gateway_replies(
        vec![
            (502, "{}".into(), 0),
            (503, "{}".into(), 0),
            (502, "{}".into(), 0),
            (503, "{}".into(), 0),
            (502, "{}".into(), 0),
            (504, "{}".into(), 0),
            (200, RESPONSES_STREAM.into(), 0),
        ],
        false,
    );
    let server = MockHttpServer::start(exhausted).await;
    let error = test_provider(&server.url())
        .stream_model_blocks(ChatRequest::new_user("task", "test"))
        .await
        .err()
        .unwrap();
    assert_eq!(error.error_code(), ErrorCode::Timeout);
    assert!(error
        .diagnostic_message()
        .contains("upstream_request_id=req-504"));
    assert_eq!(server.raw_requests().len(), 6);

    for (status, expected) in [
        (400, ErrorCode::InternalError),
        (401, ErrorCode::ProviderUnavailable),
    ] {
        let server = MockHttpServer::start(gateway_replies(
            vec![(status, "{}".into(), 0), (200, RESPONSES_STREAM.into(), 0)],
            false,
        ))
        .await;
        let error = test_provider(&server.url())
            .stream_model_blocks(ChatRequest::new_user("task", "test"))
            .await
            .err()
            .unwrap();
        assert_eq!(error.error_code(), expected);
        assert_eq!(server.raw_requests().len(), 1);
    }

    let partial = concat!(
        "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"id\":\"fc_1\",\"call_id\":\"call\",\"name\":\"shell\"}}\n\n",
        "data: {\"type\":\"error\",\"code\":\"server_overloaded\",\"message\":\"Overloaded\"}\n\n",
    );
    let server =
        MockHttpServer::start(vec![MockResponse::sse(partial), MockResponse::sse(partial)]).await;
    let error = collect_first_model_error(
        test_provider(&server.url())
            .stream_model_blocks(ChatRequest::new_user("task", "test"))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(error.error_code(), ErrorCode::ProviderUnavailable);
    assert_eq!(server.raw_requests().len(), 1);
}

#[tokio::test]
async fn billing_and_ambiguous_429_rejections_do_not_wait_for_retry() {
    for (status, body, expected, detail) in [
        (402, r#"{"error":{"code":402,"message":"Insufficient credits."}}"#.to_owned(), ErrorCode::UsageLimitExceeded, Some("Insufficient credits.")),
        (429, r#"{"error":{"code":"billing_not_active","type":"rate_limit_error","message":"Activate billing."}}"#.to_owned(), ErrorCode::UsageLimitExceeded, Some("Activate billing.")),
        (429, r#"{"error":{"type":"quota_exceeded","message":"Quota depleted."}}"#.to_owned(), ErrorCode::UsageLimitExceeded, Some("Quota depleted.")),
        (429, r#"{"error":{"type":"rate_limit_error"}}"#.to_owned() + &" ".repeat(8192), ErrorCode::UsageLimitExceeded, None),
        (429, r#"{"error":{"code":429,"message":"Balance unavailable."}}"#.to_owned(), ErrorCode::UsageLimitExceeded, Some("Balance unavailable.")),
    ] {
        let replies = gateway_replies(
            vec![(status, body, 0), (200, r#"{"status":"completed","output_text":"unexpected retry"}"#.into(), 0)],
            true,
        );
        let server = MockHttpServer::start(replies).await;
        let error = test_provider(&server.url()).chat(ChatRequest::new_user("task", "test")).await.unwrap_err();
        assert_eq!(error.error_code(), expected);
        if let Some(detail) = detail {
            assert!(error.to_api_error().message.contains(detail));
        }
        assert_eq!(server.raw_requests().len(), 1);
    }
}
