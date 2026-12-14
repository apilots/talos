use super::*;
use talos_llm_provider::test_support::{
    assert_block_completed, assert_text_delta, collect_model_events, MockHttpServer, MockResponse,
};
use talos_llm_provider::{
    Attachment, AttachmentKind, ChatRequest, LlmProvider, ModelBlockKind, ModelBlockStream,
    ModelBlockStreamEvent, PromptCacheSupport, ReasoningContinuation, ReasoningEffort,
};

#[tokio::test]
async fn anthropic_spend_cap_is_not_replayed_as_a_rate_limit() {
    let server = MockHttpServer::start(vec![MockResponse::status(
        "429 Too Many Requests",
        "application/json",
        r#"{"type":"error","error":{"type":"rate_limit_error","message":"Account spend cap reached.","details":{"error_code":"enforced_spend_limit_reached"}}}"#,
    )])
    .await;
    let provider =
        AnthropicProvider::new(AnthropicConfig::new("fixture").with_base_url(server.url()));
    let error = provider
        .chat(ChatRequest::new_user("task", "claude-sonnet-4-6"))
        .await
        .unwrap_err();
    assert_eq!(
        error.error_code(),
        talos_error::ErrorCode::UsageLimitExceeded
    );
    let public = error.to_api_error().message;
    assert!(
        public.contains("quota or credits") && public.contains("Account spend cap reached."),
        "{public}"
    );
}

#[test]
fn test_anthropic_config_builder() {
    let config = AnthropicConfig::new("test-api-key")
        .with_base_url("https://custom.anthropic.com/v1")
        .with_timeout(120);

    assert_eq!(config.api_key, "test-api-key");
    assert_eq!(config.base_url, "https://custom.anthropic.com/v1");
}

#[test]
fn anthropic_accepts_normal_sized_image_and_pdf_inputs() {
    let provider = AnthropicProvider::new(AnthropicConfig::new("test-api-key"));
    let attachments = [
        Attachment {
            file_id: None,
            kind: AttachmentKind::Image,
            filename: "fire.png".to_string(),
            media_type: "image/png".to_string(),
            bytes: vec![0_u8; 218 * 1024].into(),
        },
        Attachment {
            file_id: None,
            kind: AttachmentKind::File,
            filename: "paper.pdf".to_string(),
            media_type: "application/pdf".to_string(),
            bytes: b"%PDF-1.7".to_vec().into(),
        },
    ];

    let usage = provider
        .validate_attachments("claude-sonnet-4-6", &attachments)
        .expect("Messages image and PDF attachments should validate");

    assert_eq!(usage.item_tokens, vec![10_000, 10_000]);
}

async fn model_stream(base_url: String) -> ModelBlockStream {
    AnthropicProvider::new(AnthropicConfig::new("test-api-key").with_base_url(base_url))
        .stream_model_blocks(ChatRequest::new_user("test", "claude-test"))
        .await
        .expect("stream should start")
}

#[tokio::test]
async fn test_stream_model_blocks_maps_content_block_lifecycle() {
    let body = concat!(
        "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":10,\"cache_creation_input_tokens\":20,\"cache_read_input_tokens\":30}}}\n\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\"}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"think\"}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"signed\"}}\n\n",
        "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"text\"}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello\"}}\n\n",
        "data: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
        "data: {\"type\":\"content_block_start\",\"index\":2,\"content_block\":{\"type\":\"tool_use\",\"id\":\"call_1\",\"name\":\"read\"}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"index\":2,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\\\"/tmp/a\\\"}\"}}\n\n",
        "data: {\"type\":\"content_block_stop\",\"index\":2}\n\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":2}}\n\n",
        "data: {\"type\":\"message_stop\"}\n\n"
    )
    .to_string();
    let server = MockHttpServer::start(vec![MockResponse::sse(body)]).await;
    let events = collect_model_events(model_stream(server.url()).await).await;

    assert!(events.iter().any(|event| matches!(
        event,
        ModelBlockStreamEvent::BlockStarted(started)
            if started.model_item_id == "anthropic-block-0-thinking"
                && started.kind == ModelBlockKind::Reasoning
    )));
    assert_text_delta(&events, "anthropic-block-1-text", "hello");
    assert!(events.iter().any(|event| matches!(
        event,
        ModelBlockStreamEvent::BlockStarted(started)
            if started.model_item_id == "anthropic-block-2-tool"
                && started.provider_item_id.as_deref() == Some("call_1")
    )));
    assert_block_completed(&events, "anthropic-block-2-tool");
    assert!(events.iter().any(|event| matches!(
        event,
        ModelBlockStreamEvent::ReasoningCompleted { output }
            if output.display_text == vec!["think".to_string()]
                && matches!(output.continuation, Some(ReasoningContinuation::Blocks(ref blocks)) if blocks.len() == 1)
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        ModelBlockStreamEvent::Done { usage: Some(usage), .. }
            if usage.prompt_tokens == 60
                && usage.completion_tokens == 2
                && usage.total_tokens == 62
                && usage.cache_creation_input_tokens == Some(20)
                && usage.cache_read_input_tokens == Some(30)
    )));
}

#[test]
fn test_provider_name() {
    let config = AnthropicConfig::new("test-key");
    let provider = AnthropicProvider::new(config);
    assert_eq!(provider.name(), "anthropic");
    assert_eq!(provider.default_model(), "claude-sonnet-4-6");
    assert_eq!(
        provider.prompt_cache_support(),
        PromptCacheSupport::RequestLevel
    );
}

#[test]
fn test_build_headers() {
    let config = AnthropicConfig::new("test-api-key");
    let provider = AnthropicProvider::new(config);
    let headers = provider.build_headers().unwrap();

    assert!(headers.contains_key("x-api-key"));
    assert!(headers.contains_key("anthropic-version"));
    assert!(headers.contains_key("accept"));
    assert!(headers.contains_key("content-type"));
    assert_eq!(
        headers.get("x-talos-client").and_then(|v| v.to_str().ok()),
        Some("talos")
    );
    assert_eq!(
        headers.get("x-talos-version").and_then(|v| v.to_str().ok()),
        Some(env!("CARGO_PKG_VERSION"))
    );
    assert_eq!(
        headers.get("user-agent").and_then(|v| v.to_str().ok()),
        Some(concat!("talos/", env!("CARGO_PKG_VERSION")))
    );
}

#[test]
fn test_build_headers_for_compatible_endpoint() {
    let config = AnthropicConfig::new("test-api-key").with_base_url("https://example.com/v1");
    let provider = AnthropicProvider::new(config);
    let headers = provider.build_headers().unwrap();

    assert!(!headers.contains_key("x-api-key"));
    assert_eq!(
        headers.get("accept").and_then(|v| v.to_str().ok()),
        Some("*/*")
    );
    assert!(headers.contains_key("authorization"));
    assert_eq!(
        headers.get("authorization").and_then(|v| v.to_str().ok()),
        Some("Bearer test-api-key")
    );
    assert_eq!(
        headers.get("x-talos-client").and_then(|v| v.to_str().ok()),
        Some("talos")
    );
}

#[test]
fn test_build_request_maps_reasoning_budget() {
    for (effort, budget) in [
        (ReasoningEffort::Light, 1024),
        (ReasoningEffort::Medium, 2048),
        (ReasoningEffort::High, 4096),
        (ReasoningEffort::XHigh, 8192),
    ] {
        let mut request = ChatRequest::new_user("hello", "claude-3-5-sonnet-20241022");
        request.reasoning_effort = Some(effort);
        let built = AnthropicProvider::build_request(request, None).unwrap();
        let json = serde_json::to_value(built).unwrap();
        assert_eq!(json["thinking"]["budget_tokens"], budget);
    }

    let request = ChatRequest::new_user("hello", "claude");
    let json =
        serde_json::to_value(AnthropicProvider::build_request(request, None).unwrap()).unwrap();
    assert!(json.get("thinking").is_none());
}

#[test]
fn adaptive_requests_keep_xhigh_and_max_distinct_without_manual_budgets() {
    for (effort, expected) in [
        (Some(ReasoningEffort::XHigh), Some("xhigh")),
        (Some(ReasoningEffort::Max), Some("max")),
        (None, None),
    ] {
        let mut request = ChatRequest::new_user("hello", "claude-opus-5-5");
        request.reasoning_effort = effort;
        request.request_parameters = serde_json::from_value(serde_json::json!({
            "thinking": {"type": "adaptive"}
        }))
        .unwrap();
        let parameters = request.request_parameters.clone();
        let encoded = AnthropicProvider::build_request(request, Some(true)).unwrap();
        let body = talos_llm_provider::serialize_with_parameters(encoded, &parameters).unwrap();
        assert_eq!(body["thinking"], serde_json::json!({"type":"adaptive"}));
        assert_eq!(
            body.get("output_config"),
            expected
                .map(|effort| serde_json::json!({"effort":effort}))
                .as_ref()
        );
    }
    let mut legacy = ChatRequest::new_user("hello", "claude-haiku-4-5-20251001");
    legacy.reasoning_effort = Some(ReasoningEffort::Max);
    assert!(AnthropicProvider::build_request(legacy, None)
        .unwrap_err()
        .is_code(talos_error::ErrorCode::InvalidRequest));
}
