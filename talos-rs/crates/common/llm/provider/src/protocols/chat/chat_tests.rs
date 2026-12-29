use super::*;
use crate::protocols::test_fixtures::attachment_request;
use crate::{
    FunctionCall, ReasoningBlock, ReasoningContinuation, ReasoningEncryptedBlock,
    ReasoningSummaryBlock, ReasoningTextBlock,
};

#[tokio::test]
async fn chat_sse_error_is_not_lost_until_end_of_stream() {
    let body = "data: {\"error\":{\"code\":\"rate_limit_exceeded\",\"message\":\"SECRET\"}}\n\n";
    let response = || {
        crate::http::ModelHttpResponse::test_response(
            http::Response::builder()
                .header("x-request-id", "req-chat-fixture")
                .body(body)
                .unwrap(),
        )
    };
    let error = stream(response(), "fixture")
        .next()
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(error.error_code(), ErrorCode::UsageLimitExceeded);
    assert!(error.to_api_error().message.contains("SECRET"));
    assert!(!error.to_string().contains("SECRET"));
    assert!(error.diagnostic_message().contains("upstream_event=error"));
    assert!(error
        .diagnostic_message()
        .contains("upstream_code=rate_limit_exceeded"));
    assert!(error
        .diagnostic_message()
        .contains("upstream_request_id=req-chat-fixture"));
    assert!(!error.to_api_error().message.contains("req-chat-fixture"));
    let error = model_blocks(response(), ChatCompletionModelBlocks::openai())
        .next()
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(error.error_code(), ErrorCode::UsageLimitExceeded);
    assert!(error.to_api_error().message.contains("SECRET"));
    assert!(error
        .diagnostic_message()
        .contains("upstream_request_id=req-chat-fixture"));
    assert!(!error.to_api_error().message.contains("req-chat-fixture"));
}

#[test]
fn request_encodes_ordered_text_image_and_file_blocks() {
    let encoded = request(
        attachment_request("gpt-test"),
        false,
        ChatCompletionRequestOptions::default(),
    )
    .expect("request should encode");

    assert_eq!(
        serde_json::to_value(encoded).expect("request should serialize")["messages"][0]["content"],
        serde_json::json!([
            {"type": "text", "text": "inspect"},
            {"type": "image_url", "image_url": {"url": "data:image/png;base64,AQID"}},
            {"type": "file", "file": {"filename": "note.pdf", "file_data": "data:application/pdf;base64,BAUG"}}
        ])
    );
}

#[test]
fn request_replays_text_reasoning_before_tool_call() {
    let request = request(
        ChatRequest::builder()
            .model("deepseek-v4-pro")
            .messages(vec![ChatMessage::assistant_with_tool_calls(
                "working",
                vec![FunctionCall::new("call-1", "read", serde_json::json!({}))],
            )
            .with_reasoning_continuation(ReasoningContinuation::Text(
                "reasoning".to_string(),
            ))])
            .reasoning_effort(None)
            .build(),
        false,
        ChatCompletionRequestOptions {
            reasoning_continuation: ChatReasoningContinuationFormat::ReasoningContent,
            ..Default::default()
        },
    )
    .expect("request should build");
    let actual = serde_json::to_value(request).expect("request should serialize");

    assert_eq!(actual["messages"][0]["reasoning_content"], "reasoning");
    assert_eq!(actual["messages"][0]["tool_calls"][0]["id"], "call-1");
}

#[test]
fn request_serializes_provider_owned_reasoning_controls() {
    let request = request(
        ChatRequest::builder()
            .model("deepseek-v4-pro")
            .message("hello")
            .build(),
        false,
        ChatCompletionRequestOptions {
            reasoning: Some(ChatCompletionReasoningConfig {
                effort: "high".to_string(),
            }),
            thinking: Some(ChatCompletionThinkingConfig {
                r#type: "enabled".to_string(),
            }),
            ..Default::default()
        },
    )
    .expect("request should build");
    let actual = serde_json::to_value(request).expect("request should serialize");

    assert_eq!(actual["reasoning"]["effort"], "high");
    assert_eq!(actual["thinking"]["type"], "enabled");
}

#[test]
fn request_rejects_structured_reasoning_for_text_only_field() {
    let result = request(
        ChatRequest::builder()
            .model("deepseek-v4-pro")
            .messages(vec![ChatMessage::assistant_with_tool_calls(
                "",
                vec![FunctionCall::new("call-1", "read", serde_json::json!({}))],
            )
            .with_reasoning_continuation(ReasoningContinuation::Blocks(vec![
                ReasoningBlock::Encrypted(ReasoningEncryptedBlock {
                    provider_item_id: Some("encrypted-1".to_string()),
                    provider_index: Some(0),
                    data: "encrypted".to_string(),
                    format: Some("openrouter-v1".to_string()),
                }),
            ]))])
            .build(),
        false,
        ChatCompletionRequestOptions {
            reasoning_continuation: ChatReasoningContinuationFormat::ReasoningContent,
            ..Default::default()
        },
    );

    assert!(result.is_err());
}

#[test]
fn response_maps_reasoning_details_without_losing_order() {
    let response: ChatCompletionResponse = serde_json::from_value(serde_json::json!({
        "model": "openrouter/model",
        "choices": [{
            "message": {
                "content": "done",
                "reasoning_details": [
                    {
                        "type": "reasoning.summary",
                        "summary": "summary",
                        "id": "summary-1",
                        "format": "anthropic-claude-v1",
                        "index": 0
                    },
                    {
                        "type": "reasoning.text",
                        "text": "reasoning",
                        "signature": "signature",
                        "id": "text-1",
                        "format": "anthropic-claude-v1",
                        "index": 1
                    }
                ]
            },
            "finish_reason": "tool_calls"
        }]
    }))
    .expect("response should parse");

    let mapped = chat_response(response, "OpenRouter").expect("response should map");

    assert_eq!(
        mapped.reasoning.display_text,
        vec!["summary".to_string(), "reasoning".to_string()]
    );
    assert_eq!(
        mapped.reasoning.continuation,
        Some(ReasoningContinuation::Blocks(vec![
            ReasoningBlock::Summary(ReasoningSummaryBlock {
                provider_item_id: Some("summary-1".to_string()),
                provider_index: Some(0),
                text: "summary".to_string(),
                format: Some("anthropic-claude-v1".to_string()),
            }),
            ReasoningBlock::Text(ReasoningTextBlock {
                provider_item_id: Some("text-1".to_string()),
                provider_index: Some(1),
                text: "reasoning".to_string(),
                signature: Some("signature".to_string()),
                format: Some("anthropic-claude-v1".to_string()),
            }),
        ]))
    );
}

#[test]
fn stream_reasoning_details_merge_by_provider_index() {
    let mut details = Vec::new();

    accumulate_reasoning_detail(
        &mut details,
        ChatCompletionReasoningDetail::Text {
            text: "first ".to_string(),
            signature: None,
            id: Some("text-1".to_string()),
            format: None,
            index: Some(1),
        },
    )
    .expect("first text detail should accumulate");
    accumulate_reasoning_detail(
        &mut details,
        ChatCompletionReasoningDetail::Text {
            text: "second".to_string(),
            signature: Some("signature".to_string()),
            id: Some("text-1".to_string()),
            format: Some("anthropic-claude-v1".to_string()),
            index: Some(1),
        },
    )
    .expect("second text detail should merge");
    accumulate_reasoning_detail(
        &mut details,
        ChatCompletionReasoningDetail::Encrypted {
            data: "encrypted".to_string(),
            id: Some("encrypted-2".to_string()),
            format: Some("anthropic-claude-v1".to_string()),
            index: Some(2),
        },
    )
    .expect("encrypted detail should retain its position");

    let actual = details
        .into_iter()
        .map(ChatCompletionReasoningDetail::into_reasoning_block)
        .collect::<Vec<_>>();
    assert_eq!(
        actual,
        vec![
            ReasoningBlock::Text(ReasoningTextBlock {
                provider_item_id: Some("text-1".to_string()),
                provider_index: Some(1),
                text: "first second".to_string(),
                signature: Some("signature".to_string()),
                format: Some("anthropic-claude-v1".to_string()),
            }),
            ReasoningBlock::Encrypted(ReasoningEncryptedBlock {
                provider_item_id: Some("encrypted-2".to_string()),
                provider_index: Some(2),
                data: "encrypted".to_string(),
                format: Some("anthropic-claude-v1".to_string()),
            }),
        ]
    );
}

#[test]
fn text_replay_refuses_nonempty_signatures_but_explicit_omit_remains_outbound_only() {
    for signature in [None, Some(""), Some("signature-evidence")] {
        let message = ChatMessage::assistant("answer").with_reasoning_continuation(
            ReasoningContinuation::Blocks(vec![ReasoningBlock::Text(ReasoningTextBlock {
                provider_item_id: Some("rs-1".into()),
                provider_index: Some(0),
                text: "thought".into(),
                signature: signature.map(str::to_owned),
                format: None,
            })]),
        );
        for format in [
            ChatReasoningContinuationFormat::Reasoning,
            ChatReasoningContinuationFormat::ReasoningContent,
            ChatReasoningContinuationFormat::Omit,
            ChatReasoningContinuationFormat::ReasoningDetails,
        ] {
            let request = ChatRequest::builder()
                .model("opaque-model")
                .messages(vec![message.clone()])
                .build();
            let encoded = request.clone();
            let result = super::request(
                encoded,
                false,
                ChatCompletionRequestOptions {
                    reasoning_continuation: format,
                    ..Default::default()
                },
            );
            if signature.is_some_and(|value| !value.is_empty())
                && matches!(
                    format,
                    ChatReasoningContinuationFormat::Reasoning
                        | ChatReasoningContinuationFormat::ReasoningContent
                )
            {
                let error = result.unwrap_err();
                assert_eq!(error.error_code(), ErrorCode::InvalidRequest);
                assert!(!error.to_string().contains("signature-evidence"));
            } else {
                let body = serde_json::to_value(result.unwrap()).unwrap();
                assert_eq!(body["messages"][0]["content"], "answer");
                if format == ChatReasoningContinuationFormat::Omit {
                    assert!(body["messages"][0].get("reasoning").is_none());
                    assert!(body["messages"][0].get("reasoning_details").is_none());
                }
                if format == ChatReasoningContinuationFormat::ReasoningDetails {
                    assert_eq!(
                        body["messages"][0]["reasoning_details"][0]["signature"],
                        signature
                            .map(serde_json::Value::from)
                            .unwrap_or(serde_json::Value::Null)
                    );
                }
            }
            assert_eq!(request.messages, vec![message.clone()]);
        }
    }
}

#[tokio::test]
async fn native_stream_modes_preserve_their_existing_reasoning_representations() {
    let sse = format!(
        "data: {}\n\ndata: [DONE]\n\n",
        serde_json::json!({"choices":[{"delta":{"reasoning":"plain","reasoning_details":[{"type":"reasoning.encrypted","data":"opaque","id":"rs-1","index":0}]},"finish_reason":"stop"}]})
    );
    for (options, structured) in [
        (ChatCompletionModelBlocks::openai(), false),
        (ChatCompletionModelBlocks::openrouter(), true),
    ] {
        let response =
            crate::http::ModelHttpResponse::test_response(http::Response::new(sse.clone()));
        let mut stream = model_blocks(response, options);
        let mut continuation = None;
        while let Some(event) = stream.next().await {
            if let ModelBlockStreamEvent::ReasoningCompleted { output } = event.unwrap() {
                continuation = output.continuation;
            }
        }
        if structured {
            assert!(
                matches!(continuation,Some(ReasoningContinuation::Blocks(blocks)) if matches!(&blocks[0],ReasoningBlock::Encrypted(block) if block.data=="opaque"))
            );
        } else {
            assert_eq!(
                continuation,
                Some(ReasoningContinuation::Text("plain".into()))
            );
        }
    }
}

#[test]
fn chat_usage_preserves_reported_cache_write_and_missing_values() {
    for cache_write in [Some(40), Some(0), None] {
        let mut details = serde_json::json!({"cached_tokens": 32});
        if let Some(tokens) = cache_write {
            details["cache_write_tokens"] = serde_json::json!(tokens);
        }
        let mapped = usage(
            serde_json::from_value(serde_json::json!({
                "prompt_tokens": 100,
                "completion_tokens": 10,
                "total_tokens": 110,
                "prompt_tokens_details": details,
            "cache_creation": {"cache_creation_input_tokens": 72, "ephemeral_5m_input_tokens": 96}
            }))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(mapped.cache_read_input_tokens, Some(32));
        assert_eq!(mapped.cache_creation_input_tokens, cache_write);
        assert_eq!(mapped.total_tokens, 110);
    }
}

fn segmented_chat_options() -> ChatCompletionModelBlocks {
    ChatCompletionModelBlocks {
        provider_name: "ChatFixture".to_owned(),
        item_prefix: "fixture".to_owned(),
        reasoning_keys: &["reasoning_content", "thinking", "reasoning"],
        segment_after_boundary: true,
        ignore_empty_text: true,
        ignore_whitespace_reasoning: true,
        ignore_reasoning_after_assistant: true,
        reasoning_format: ChatReasoningStreamFormat::TextAliases,
    }
}

#[tokio::test(flavor = "current_thread")]
async fn chat_stream_waits_for_tool_name_before_starting_tool_block() {
    use crate::test_support::{assert_block_completed, collect_model_events};

    let (log, _guard) = crate::test_support::capture_logs();
    let sse = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"\",\"role\":\"assistant\",\"reasoning_content\":\"\"}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\"}]}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"name\":\"Read\",\"arguments\":\"\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"path\\\": \\\"\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"README.md\\\"}\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n"
    );
    let response = crate::http::ModelHttpResponse::test_response(http::Response::new(sse));
    let events = collect_model_events(model_blocks(response, segmented_chat_options())).await;
    assert!(events.iter().any(|event| matches!(
        event,
        ModelBlockStreamEvent::BlockStarted(started)
            if started.model_item_id == "fixture-tool-0"
                && started.provider_item_id.as_deref() == Some("call_1")
                && started.tool_call.as_ref().and_then(|c| c.tool_name.as_deref()) == Some("Read")
    )));
    let tool_arguments: String = events
        .iter()
        .filter_map(|event| match event {
            ModelBlockStreamEvent::BlockDelta {
                model_item_id,
                delta: ModelBlockDelta::ToolArguments { delta },
            } if model_item_id == "fixture-tool-0" => Some(delta.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(tool_arguments, "{\"path\": \"README.md\"}");
    assert_block_completed(&events, "fixture-tool-0");

    assert!(log.is_empty());

    // A stream can end before naming the tool or reporting a finish reason.
    let partial = serde_json::json!({"tool_calls":[{"index":0,"id":"private-call-id"}]});
    let empty = serde_json::json!({});
    for (delta, reason, eof, logged_reason) in [
        (&partial, None, false, "stop"),
        (&empty, Some("tool_calls"), false, "tool_calls"),
        (&empty, Some("function_call"), false, "function_call"),
        (&empty, Some("stop"), true, "stop"),
        (&empty, Some("private-reason"), true, "other"),
        (&empty, None, true, "missing"),
    ] {
        let frame = serde_json::json!({"choices": [{"delta": delta, "finish_reason": reason}]});
        let end = if eof { "" } else { "data: [DONE]\n\n" };
        let response = http::Response::builder()
            .header("x-ds-trace-id", "trace-fixture")
            .body(format!("data: {frame}\n\n{end}"))
            .unwrap();
        let events = collect_model_events(model_blocks(
            crate::http::ModelHttpResponse::test_response(response),
            segmented_chat_options(),
        ))
        .await;
        if eof {
            assert!(!events
                .iter()
                .any(|event| matches!(event, ModelBlockStreamEvent::Done { .. })));
        } else {
            assert!(
                matches!(events.last(), Some(ModelBlockStreamEvent::Done { finish_reason, .. })
                if finish_reason.as_deref() == Some(reason.unwrap_or("stop")))
            );
        }
        let raw = log.take_string();
        assert!(!raw.contains("private-"));
        let entry: Value = serde_json::from_str(raw.trim()).unwrap();
        assert_eq!(entry["level"], "WARN");
        let fields = &entry["fields"];
        assert_eq!(fields["event"], "chat_stream_finish");
        assert_eq!(fields["eof"], eof);
        assert_eq!(fields["finish_reason"], logged_reason);
        assert_eq!(fields["fallback"], !eof && reason.is_none());
        assert_eq!(
            fields["tool_indices"],
            usize::from(delta.get("tool_calls").is_some())
        );
        assert_eq!(fields["parsed_calls"], 0);
        assert_eq!(fields["context"], "upstream_request_id=trace-fixture");
    }
}

#[tokio::test]
async fn chat_stream_segments_blocks_across_tool_calls_boundary() {
    use crate::test_support::{assert_block_completed, assert_text_delta, collect_model_events};

    let assistant_boundary_sse = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"before\"}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"after\"}}]}\n\n",
        "data: [DONE]\n\n"
    );
    let events = collect_model_events(model_blocks(
        crate::http::ModelHttpResponse::test_response(http::Response::new(assistant_boundary_sse)),
        segmented_chat_options(),
    ))
    .await;
    assert_block_completed(&events, "fixture-choice-0-assistant");
    assert_text_delta(&events, "fixture-choice-0-assistant-1", "after");

    let reasoning_boundary_sse = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"r1\"}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"r2\"}}]}\n\n",
        "data: [DONE]\n\n"
    );
    let events = collect_model_events(model_blocks(
        crate::http::ModelHttpResponse::test_response(http::Response::new(reasoning_boundary_sse)),
        segmented_chat_options(),
    ))
    .await;
    assert_block_completed(&events, "fixture-choice-0-reasoning");
    assert!(events.iter().any(|event| matches!(
        event,
        ModelBlockStreamEvent::BlockDelta { model_item_id, delta: ModelBlockDelta::ReasoningText { delta } }
            if model_item_id == "fixture-choice-0-reasoning-1" && delta == "r2"
    )));
}

#[tokio::test]
async fn chat_stream_filters_empty_text_whitespace_and_late_reasoning() {
    use crate::test_support::collect_model_events;

    let filter_sse = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"\"}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\" \"}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"\\n\"}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\" \"}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"\\n\"}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"visible\"}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"late\"}}]}\n\n",
        "data: [DONE]\n\n"
    );
    let response = crate::http::ModelHttpResponse::test_response(http::Response::new(filter_sse));
    let events = collect_model_events(model_blocks(response, segmented_chat_options())).await;
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(
                event,
                ModelBlockStreamEvent::BlockStarted(started) if started.kind == ModelBlockKind::AssistantText
            ))
            .count(),
        1
    );
    assert!(!events.iter().any(|event| matches!(
        event,
        ModelBlockStreamEvent::BlockStarted(started) if started.kind == ModelBlockKind::Reasoning
    )));
    assert_eq!(
        events
            .iter()
            .filter_map(|event| match event {
                ModelBlockStreamEvent::BlockDelta {
                    delta: ModelBlockDelta::AssistantText { delta },
                    ..
                } => Some(delta.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>(),
        vec![" ", "\n", "visible"]
    );
}

#[tokio::test]
async fn chat_stream_buffers_split_sse_lines_and_rejects_invalid_json() {
    use crate::test_support::{
        assert_invalid_sse_json, assert_text_delta, collect_model_events, post_test_json,
        MockHttpServer, MockResponse,
    };

    let server = MockHttpServer::start(vec![MockResponse::sse_chunks(vec![
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"he".to_string(),
        "llo\"}}]}\n\n".to_string(),
        "data: [DONE]\n\n".to_string(),
    ])])
    .await;
    let response = post_test_json(server.url(), crate::LlmProtocol::Chat, true).await;
    let events = collect_model_events(model_blocks(response, segmented_chat_options())).await;
    assert_text_delta(&events, "fixture-choice-0-assistant", "hello");

    assert_invalid_sse_json(|url| async move {
        let response = post_test_json(url, crate::LlmProtocol::Chat, true).await;
        model_blocks(response, segmented_chat_options())
    })
    .await;
}

#[test]
fn reasoning_delta_reads_structured_reasoning_content_fragments() {
    let delta = serde_json::json!({
        "reasoning_content": [
            {"text": "first "},
            {"content": "second"}
        ]
    });
    assert_eq!(
        reasoning_delta(&delta, &["reasoning_content", "thinking", "reasoning"]).as_deref(),
        Some("first second")
    );
}
