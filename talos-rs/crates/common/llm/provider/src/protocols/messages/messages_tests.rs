use super::*;
use crate::protocols::test_fixtures::attachment_request;

#[tokio::test]
async fn messages_stream_error_has_safe_request_diagnostics() {
    let body = "data: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"secret body\"}}\n\n";
    let response = || {
        crate::http::ModelHttpResponse::test_response(
            http::Response::builder()
                .header("request-id", "sk-secret-value")
                .body(body)
                .unwrap(),
        )
    };
    for error in [
        stream(response(), "fixture")
            .next()
            .await
            .unwrap()
            .unwrap_err(),
        model_blocks(response(), "fixture", "fixture")
            .next()
            .await
            .unwrap()
            .unwrap_err(),
    ] {
        let diagnostic = error.diagnostic_message();
        assert!(error.to_api_error().message.contains("secret body"));
        assert!(diagnostic.contains("upstream_event=error"));
        assert!(diagnostic.contains("upstream_code=overloaded_error"));
        assert!(!diagnostic.contains("upstream_request_id="));
        assert!(!diagnostic.contains("sk-secret-value"));
        assert!(!diagnostic.contains("secret body"));
    }
}

#[test]
fn request_encodes_ordered_text_image_and_document_blocks() {
    let encoded = request(
        attachment_request("claude-test"),
        None,
        MessagesRequestOptions::default(),
    )
    .expect("request should encode");

    assert_eq!(
        serde_json::to_value(encoded).expect("request should serialize")["messages"][0]["content"],
        serde_json::json!([
            {"type": "text", "text": "inspect"},
            {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AQID"}},
            {"type": "document", "source": {"type": "base64", "media_type": "application/pdf", "data": "BAUG"}}
        ])
    );
}
use crate::{
    CacheControl, CacheControlKind, ReasoningBlock, ReasoningContinuation, ReasoningEffort,
    ReasoningEncryptedBlock, ReasoningTextBlock,
};

#[test]
fn request_uses_provider_owned_thinking_options() {
    let request = request(
        ChatRequest::builder()
            .model("claude-sonnet-4-6")
            .message("hello")
            .reasoning_effort(Some(ReasoningEffort::High))
            .build(),
        Some(true),
        MessagesRequestOptions {
            thinking: Some(MessagesThinkingConfig {
                r#type: "enabled".to_string(),
                budget_tokens: Some(4096),
            }),
            ..Default::default()
        },
    )
    .expect("request should build");

    let actual = serde_json::to_value(request).expect("request should serialize");

    assert_eq!(actual["thinking"]["budget_tokens"], 4096);
}

#[test]
fn request_serializes_provider_owned_output_effort() {
    let request = request(
        ChatRequest::builder()
            .model("deepseek-v4-pro")
            .message("hello")
            .build(),
        None,
        MessagesRequestOptions {
            thinking: Some(MessagesThinkingConfig {
                r#type: "enabled".to_string(),
                budget_tokens: None,
            }),
            output_config: Some(MessagesOutputConfig {
                effort: "max".to_string(),
            }),
        },
    )
    .expect("request should build");
    let actual = serde_json::to_value(request).expect("request should serialize");

    assert_eq!(actual["thinking"]["type"], "enabled");
    assert!(actual["thinking"].get("budget_tokens").is_none());
    assert_eq!(actual["output_config"]["effort"], "max");
}

#[test]
fn assistant_replays_reasoning_blocks_before_tool_calls() {
    let continuation = ReasoningContinuation::Blocks(vec![
        ReasoningBlock::Text(ReasoningTextBlock {
            provider_item_id: Some("thinking-1".to_string()),
            provider_index: None,
            text: "reasoning".to_string(),
            signature: Some("signature".to_string()),
            format: Some("anthropic-claude-v1".to_string()),
        }),
        ReasoningBlock::Encrypted(ReasoningEncryptedBlock {
            provider_item_id: Some("thinking-2".to_string()),
            provider_index: None,
            data: "encrypted".to_string(),
            format: Some("anthropic-claude-v1".to_string()),
        }),
    ]);
    let (_, messages) = messages(vec![ChatMessage::assistant_with_tool_calls(
        "working",
        vec![FunctionCall::new("call-1", "read", serde_json::json!({}))],
    )
    .with_reasoning_continuation(continuation)])
    .expect("messages should map");
    let blocks = messages[0]
        .content
        .as_array()
        .expect("assistant content should use blocks");

    assert_eq!(
        blocks
            .iter()
            .map(|block| block["type"].as_str().unwrap_or_default())
            .collect::<Vec<_>>(),
        vec!["thinking", "redacted_thinking", "text", "tool_use"]
    );
}

#[test]
fn response_separates_display_reasoning_from_replay_blocks() {
    let content = vec![
        MessagesContent {
            content_type: "thinking".to_string(),
            text: None,
            thinking: Some("visible".to_string()),
            signature: Some("signature".to_string()),
            data: None,
            id: Some("thinking-1".to_string()),
            name: None,
            input: None,
        },
        MessagesContent {
            content_type: "redacted_thinking".to_string(),
            text: None,
            thinking: None,
            signature: None,
            data: Some("encrypted".to_string()),
            id: Some("thinking-2".to_string()),
            name: None,
            input: None,
        },
    ];

    let (_, reasoning, _) = response_content(&content);

    assert_eq!(reasoning.display_text, vec!["visible".to_string()]);
    assert!(matches!(
        reasoning.continuation,
        Some(ReasoningContinuation::Blocks(blocks)) if blocks.len() == 2
    ));
}

#[test]
fn usage_includes_messages_cache_read_and_creation_tokens() {
    let usage = usage_from_messages(
        &MessagesUsage {
            input_tokens: 10,
            output_tokens: 3,
            cache_creation_input_tokens: Some(20),
            cache_read_input_tokens: Some(30),
        },
        3,
    )
    .expect("usage should map");

    assert_eq!(usage.prompt_tokens, 60);
    assert_eq!(usage.completion_tokens, 3);
    assert_eq!(usage.total_tokens, 63);
    assert_eq!(usage.cache_creation_input_tokens, Some(20));
    assert_eq!(usage.cache_read_input_tokens, Some(30));
}

#[tokio::test]
async fn thinking_and_text_content_indices_do_not_create_gaps_in_tool_ordinals() {
    let events = [
        serde_json::json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"thought","signature":"signature"}}),
        serde_json::json!({"type":"content_block_stop","index":0}),
        serde_json::json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"call-1","name":"echo","input":{}}}),
        serde_json::json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"n\":1}"}}),
        serde_json::json!({"type":"content_block_stop","index":1}),
        serde_json::json!({"type":"content_block_start","index":2,"content_block":{"type":"text","text":"commentary"}}),
        serde_json::json!({"type":"content_block_stop","index":2}),
        serde_json::json!({"type":"content_block_start","index":3,"content_block":{"type":"tool_use","id":"call-3","name":"echo","input":{}}}),
        serde_json::json!({"type":"content_block_delta","index":3,"delta":{"type":"input_json_delta","partial_json":"{\"n\":3}"}}),
        serde_json::json!({"type":"content_block_stop","index":3}),
        serde_json::json!({"type":"message_stop"}),
    ];
    let sse = events
        .iter()
        .map(|event| format!("data: {event}\n\n"))
        .collect::<String>();
    let response = crate::http::ModelHttpResponse::test_response(http::Response::new(sse));
    let mut stream = model_blocks(response, "fixture", "fixture");
    let mut calls = Vec::new();
    let mut arguments = Vec::new();
    let mut reasoning = None;
    while let Some(event) = stream.next().await {
        match event.unwrap() {
            ModelBlockStreamEvent::BlockStarted(block)
                if block.kind == ModelBlockKind::ToolCall =>
            {
                let tool = block.tool_call.unwrap();
                calls.push((tool.index, tool.call_id.unwrap(), block.model_item_id));
            }
            ModelBlockStreamEvent::BlockDelta {
                model_item_id,
                delta: ModelBlockDelta::ToolArguments { delta },
            } => arguments.push((model_item_id, delta)),
            ModelBlockStreamEvent::ReasoningCompleted { output } => reasoning = output.continuation,
            _ => {}
        }
    }
    assert_eq!(
        calls,
        vec![
            (0, "call-1".into(), "fixture-block-1-tool".into()),
            (1, "call-3".into(), "fixture-block-3-tool".into())
        ]
    );
    assert_eq!(
        arguments,
        vec![
            ("fixture-block-1-tool".into(), "{\"n\":1}".into()),
            ("fixture-block-3-tool".into(), "{\"n\":3}".into())
        ]
    );
    let Some(ReasoningContinuation::Blocks(blocks)) = reasoning else {
        panic!("thinking continuation must remain structured");
    };
    let ReasoningBlock::Text(block) = &blocks[0] else {
        panic!("expected signed thinking");
    };
    assert_eq!(block.provider_index, Some(0));
    assert_eq!(block.signature.as_deref(), Some("signature"));
}

#[test]
fn messages_encodes_roles_tool_results_tools_and_system_cache_control() {
    let mut first = ChatMessage::system("System text");
    first.cache_control = Some(CacheControl {
        kind: CacheControlKind::Ephemeral,
    });
    let (system_blocks, converted) = messages(vec![
        first,
        ChatMessage::system("Workspace context"),
        ChatMessage::user("Hello"),
        ChatMessage::assistant("Hi there!"),
        ChatMessage::tool("call_1", "read", "done"),
    ])
    .expect("messages should map");
    let system_json = serde_json::to_value(system_blocks.unwrap()).unwrap();
    assert_eq!(system_json.as_array().map(Vec::len), Some(2));
    assert_eq!(system_json[0]["cache_control"]["type"], "ephemeral");
    assert_eq!(system_json[1]["text"], "Workspace context");
    assert_eq!(converted.len(), 3);
    assert_eq!(converted[0].role, "user");
    assert_eq!(converted[1].role, "assistant");
    assert_eq!(converted[2].role, "user");
    assert!(converted[0].content.is_array());
    assert!(converted[1].content.is_array());
    assert!(converted[2].content.is_array());

    let tool = tools(Some(vec![ToolDefinition::new(
        "search",
        "Search docs",
        Some(serde_json::json!({"type": "object"})),
    )]))
    .unwrap();
    assert_eq!(serde_json::to_value(&tool[0]).unwrap()["name"], "search");

    let text_json = serde_json::to_string(&text_block("hello".into(), None)).unwrap();
    assert!(!text_json.contains("cache_control") && !text_json.contains("null"));
}

#[tokio::test]
async fn messages_stream_buffers_split_sse_lines_and_rejects_invalid_json() {
    use crate::test_support::{
        assert_invalid_sse_json, assert_text_delta, collect_model_events, post_test_json,
        MockHttpServer, MockResponse,
    };

    let server = MockHttpServer::start(vec![MockResponse::sse_chunks(vec![
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\"}}\n\n"
            .to_string(),
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"he".to_string(),
        "llo\"}}\n\n".to_string(),
        "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n".to_string(),
        "data: {\"type\":\"message_stop\"}\n\n".to_string(),
    ])])
    .await;
    let response = post_test_json(server.url(), crate::LlmProtocol::Messages, true).await;
    let events = collect_model_events(model_blocks(response, "fixture", "fixture")).await;
    assert_text_delta(&events, "fixture-block-0-text", "hello");

    assert_invalid_sse_json(|url| async move {
        let response = post_test_json(url, crate::LlmProtocol::Messages, true).await;
        model_blocks(response, "fixture", "fixture")
    })
    .await;
}

#[tokio::test]
async fn messages_text_stream_ignores_null_usage_and_streams_split_frames() {
    use crate::test_support::{post_test_json, MockHttpServer, MockResponse};

    let server = MockHttpServer::start(vec![
        MockResponse::sse_chunks(vec![
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":null}}\n\n"
                .to_string(),
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"he".to_string(),
            "llo\"}}\n\n".to_string(),
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n"
                .to_string(),
            "data: {\"type\":\"message_stop\"}\n\n".to_string(),
        ]),
        MockResponse::sse("data: {not-json}\n\n"),
    ])
    .await;

    let response = post_test_json(server.url(), crate::LlmProtocol::Messages, true).await;
    let mut chat_stream = stream(response, "fixture");
    let mut text = String::new();
    let mut finish_reason = None;
    while let Some(chunk) = chat_stream.next().await {
        let chunk = chunk.expect("plain-text stream should ignore null usage");
        text.push_str(&chunk.delta);
        if chunk.finish_reason.is_some() {
            finish_reason = chunk.finish_reason;
        }
    }
    assert_eq!(text, "hello");
    assert_eq!(finish_reason.as_deref(), Some("end_turn"));

    let invalid_response = post_test_json(server.url(), crate::LlmProtocol::Messages, true).await;
    let err = stream(invalid_response, "fixture")
        .next()
        .await
        .expect("invalid JSON frame should yield error")
        .unwrap_err();
    assert_eq!(err.error_code(), talos_error::ErrorCode::InternalError);
    assert!(err.to_string().contains("invalid SSE JSON"), "{err}");
}
