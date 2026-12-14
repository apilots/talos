use super::*;
use crate::protocols::test_fixtures::attachment_request;
use crate::test_support::collect_chat_text;
use crate::FunctionCall;
use crate::{
    ModelBlockDelta, ModelBlockKind, ModelBlockStream, ModelBlockStreamEvent, ModelOutputPhase,
    ReasoningOutput, Usage,
};

#[derive(Default)]
struct StreamSummary {
    calls: Vec<(usize, String, Option<String>, String)>,
    tool_arguments: Vec<(String, String)>,
    completed_arguments: Vec<String>,
    reasoning: String,
    text: String,
    phases: Vec<ModelOutputPhase>,
    completions: usize,
    finished_reasoning: Option<ReasoningOutput>,
    finish_usage: Option<Usage>,
}

async fn collect_summary(mut stream: ModelBlockStream) -> StreamSummary {
    let mut summary = StreamSummary::default();
    let mut current_args = String::new();
    while let Some(event) = stream.next().await {
        match event.unwrap() {
            ModelBlockStreamEvent::BlockStarted(block) => match block.kind {
                ModelBlockKind::AssistantText => summary.phases.push(block.output_phase),
                ModelBlockKind::ToolCall => {
                    let tool = block.tool_call.unwrap();
                    summary.calls.push((
                        tool.index,
                        tool.call_id.unwrap_or_default(),
                        tool.tool_name,
                        block.model_item_id,
                    ));
                }
                _ => {}
            },
            ModelBlockStreamEvent::BlockDelta {
                model_item_id,
                delta,
            } => match delta {
                ModelBlockDelta::AssistantText { delta } => summary.text.push_str(&delta),
                ModelBlockDelta::ReasoningText { delta } => summary.reasoning.push_str(&delta),
                ModelBlockDelta::ToolArguments { delta } => {
                    current_args.push_str(&delta);
                    summary.tool_arguments.push((model_item_id, delta));
                }
                ModelBlockDelta::ToolProgress { .. } => {}
            },
            ModelBlockStreamEvent::BlockCompleted(_) => {
                summary.completions += 1;
                if !current_args.is_empty() {
                    summary
                        .completed_arguments
                        .push(std::mem::take(&mut current_args));
                }
            }
            ModelBlockStreamEvent::ReasoningCompleted { output } => {
                summary.finished_reasoning = Some(output);
            }
            ModelBlockStreamEvent::Done { usage, .. } => summary.finish_usage = usage,
            ModelBlockStreamEvent::AssistantTextPhase { .. } => {}
        }
    }
    summary
}

fn test_sse(events: &[Value]) -> crate::http::ModelHttpResponse {
    let sse = events
        .iter()
        .map(|event| format!("data: {event}\n\n"))
        .collect::<String>();
    crate::http::ModelHttpResponse::test_response(http::Response::new(sse))
}

#[test]
fn request_encodes_ordered_text_image_and_file_blocks() {
    let encoded = request(
        attachment_request("gpt-test"),
        None,
        ResponsesRequestOptions::default(),
    )
    .expect("request should encode");

    assert_eq!(
        serde_json::to_value(encoded).expect("request should serialize")["input"][0]["content"],
        serde_json::json!([
            {"type": "input_text", "text": "inspect"},
            {"type": "input_image", "image_url": "data:image/png;base64,AQID"},
            {"type": "input_file", "filename": "note.pdf", "file_data": "data:application/pdf;base64,BAUG"}
        ])
    );
}
use crate::{
    ReasoningBlock, ReasoningContinuation, ReasoningEffort, ReasoningEncryptedBlock,
    ReasoningSummaryBlock,
};

#[test]
fn responses_request_serializes_tools_reasoning_and_function_output() {
    let continuation = ReasoningContinuation::Blocks(vec![
        ReasoningBlock::Summary(ReasoningSummaryBlock {
            provider_item_id: Some("rs_1".to_string()),
            provider_index: None,
            text: "summary".to_string(),
            format: Some("openai-responses-v1".to_string()),
        }),
        ReasoningBlock::Encrypted(ReasoningEncryptedBlock {
            provider_item_id: Some("rs_1".to_string()),
            provider_index: None,
            data: "encrypted".to_string(),
            format: Some("openai-responses-v1".to_string()),
        }),
    ]);
    let request = request(
        ChatRequest::builder()
            .model("gpt-5")
            .messages(vec![
                ChatMessage::system("System"),
                ChatMessage::user("Hello"),
                ChatMessage::assistant_with_tool_calls(
                    "Using a tool",
                    vec![FunctionCall::new(
                        "call_1",
                        "read",
                        serde_json::json!({"path": "/tmp/a"}),
                    )],
                )
                .with_reasoning_continuation(continuation),
                ChatMessage::tool("call_1", "read", "file body"),
            ])
            .max_tokens(100)
            .tools(vec![ToolDefinition::new(
                "read",
                "Read file",
                Some(serde_json::json!({"type": "object"})),
            )])
            .tool_choice(ToolChoice::Named {
                name: "read".to_string(),
            })
            .parallel_tool_calls(true)
            .reasoning_effort(Some(ReasoningEffort::High))
            .build(),
        Some(true),
        ResponsesRequestOptions {
            reasoning: Some(ResponsesReasoning {
                effort: "high".to_string(),
                summary: None,
            }),
            include: Some(vec!["reasoning.encrypted_content".to_string()]),
        },
    )
    .expect("request should build");

    let json = serde_json::to_value(&request).expect("request should serialize");

    assert_eq!(json["model"], "gpt-5");
    assert_eq!(json["max_output_tokens"], 100);
    assert_eq!(json["stream"], true);
    assert_eq!(json["tools"][0]["type"], "function");
    assert_eq!(json["tool_choice"]["name"], "read");
    assert_eq!(json["reasoning"]["effort"], "high");
    assert_eq!(json["include"][0], "reasoning.encrypted_content");
    assert_eq!(json["input"][2]["type"], "reasoning");
    assert_eq!(json["input"][2]["id"], "rs_1");
    assert_eq!(json["input"][4]["type"], "function_call");
    assert!(json["input"]
        .as_array()
        .expect("input should be array")
        .iter()
        .any(|item| item["type"] == "function_call_output" && item["call_id"] == "call_1"));
}

#[test]
fn responses_chat_response_reads_output_items() {
    let response: ResponsesResponse = serde_json::from_value(serde_json::json!({
        "id": "resp_1",
        "model": "gpt-5",
        "status": "completed",
        "output": [
            {
                "type": "reasoning",
                "summary": [{"type": "summary_text", "text": "thinking"}]
            },
            {
                "type": "message",
                "content": [{"type": "output_text", "text": "hello"}]
            },
            {
                "type": "function_call",
                "call_id": "call_1",
                "name": "read",
                "arguments": "{\"path\":\"/tmp/a\"}"
            }
        ],
        "usage": {
            "input_tokens": 10,
            "output_tokens": 2,
            "output_tokens_details": {"reasoning_tokens": 1},
            "total_tokens": 12,
            "input_tokens_details": {"cached_tokens": 1, "cache_write_tokens": 6}
        }
    }))
    .expect("response should parse");

    let mapped = chat_response(response).unwrap();

    assert_eq!(mapped.content, "hello");
    assert_eq!(mapped.reasoning.display_text, vec!["thinking".to_string()]);
    assert!(matches!(
        mapped.reasoning.continuation,
        Some(ReasoningContinuation::Blocks(blocks)) if blocks.len() == 1
    ));
    assert_eq!(mapped.usage.total_tokens, 12);
    assert_eq!(mapped.usage.completion_tokens, 2);
    assert_eq!(mapped.usage.reasoning_tokens, Some(1));
    assert_eq!(mapped.usage.cache_creation_input_tokens, Some(6));
    assert_eq!(mapped.usage.cache_read_input_tokens, Some(1));
    let calls = mapped.tool_calls.expect("tool calls should exist");
    assert_eq!(calls[0].name, "read");
    assert_eq!(calls[0].arguments["path"], "/tmp/a");
    assert_eq!(mapped.finish_reason.as_deref(), Some("stop"));
}

#[test]
fn responses_chat_response_does_not_duplicate_output_text() {
    let response: ResponsesResponse = serde_json::from_value(serde_json::json!({
        "id": "resp_1",
        "model": "gpt-5",
        "status": "completed",
        "output_text": "hello",
        "output": [
            {
                "type": "message",
                "content": [{"type": "output_text", "text": "hello"}]
            }
        ]
    }))
    .expect("response should parse");

    let mapped = chat_response(response).unwrap();

    assert_eq!(mapped.content, "hello");
}

#[tokio::test]
async fn reasoning_and_text_output_indices_do_not_create_gaps_in_tool_ordinals() {
    let events = [
        serde_json::json!({"type":"response.output_item.added","output_index":0,"item":{"type":"reasoning","id":"rs-0"}}),
        serde_json::json!({"type":"response.output_item.done","output_index":0,"item":{"type":"reasoning","id":"rs-0","encrypted_content":"opaque"}}),
        serde_json::json!({"type":"response.output_item.added","output_index":1,"item":{"type":"function_call","id":"fc-1","call_id":"call-1","name":"echo","arguments":""}}),
        serde_json::json!({"type":"response.function_call_arguments.delta","output_index":1,"delta":"{\"n\":1}"}),
        serde_json::json!({"type":"response.output_item.done","output_index":1,"item":{"type":"function_call","id":"fc-1"}}),
        serde_json::json!({"type":"response.output_item.added","output_index":2,"item":{"type":"message","id":"msg-2"}}),
        serde_json::json!({"type":"response.output_item.done","output_index":2,"item":{"type":"message","id":"msg-2"}}),
        serde_json::json!({"type":"response.output_item.added","output_index":3,"item":{"type":"function_call","id":"fc-3","call_id":"call-3","name":"echo","arguments":""}}),
        serde_json::json!({"type":"response.function_call_arguments.delta","output_index":3,"delta":"{\"n\":3}"}),
        serde_json::json!({"type":"response.output_item.done","output_index":3,"item":{"type":"function_call","id":"fc-3"}}),
        serde_json::json!({"type":"response.completed","response":{"status":"completed"}}),
    ];
    for options in [
        ResponsesModelBlocks::openai(),
        ResponsesModelBlocks::openrouter(),
    ] {
        let prefix = options.item_prefix.clone();
        let summary = collect_summary(model_blocks(test_sse(&events), options)).await;
        assert_eq!(
            summary
                .calls
                .iter()
                .map(|(idx, call_id, _, item_id)| (*idx, call_id.clone(), item_id.clone()))
                .collect::<Vec<_>>(),
            vec![
                (0, "call-1".into(), format!("{prefix}-response-1-tool")),
                (1, "call-3".into(), format!("{prefix}-response-3-tool"))
            ]
        );
        assert_eq!(
            summary.tool_arguments,
            vec![
                (format!("{prefix}-response-1-tool"), "{\"n\":1}".into()),
                (format!("{prefix}-response-3-tool"), "{\"n\":3}".into())
            ]
        );
    }
}

#[test]
fn encrypted_reasoning_round_trips_with_an_empty_summary() {
    let item = serde_json::json!({
        "type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "opaque"
    });
    let response: ResponsesResponse = serde_json::from_value(serde_json::json!({
        "status": "completed", "output": [item]
    }))
    .unwrap();
    let mapped = chat_response(response).unwrap();
    assert!(mapped.reasoning.display_text.is_empty());
    let messages = vec![ChatMessage::assistant("")
        .with_reasoning_continuation(mapped.reasoning.continuation.unwrap())];
    assert_eq!(
        input_with_contract(messages.clone(), ResponsesContract::Official).unwrap(),
        vec![item]
    );
    assert_eq!(
        input(messages).unwrap(),
        vec![serde_json::json!({"type":"reasoning","id":"rs_1","encrypted_content":"opaque"})]
    );
}

#[test]
fn responses_json_reports_terminal_outcomes_and_preserves_refusal_text() {
    let failed = serde_json::from_value(serde_json::json!({
        "status": "failed", "error": {"code": "rate_limit_exceeded", "message": "private"}
    }))
    .unwrap();
    let error = official_chat_response(failed).unwrap_err().to_api_error();
    assert_eq!(error.code, talos_error::ErrorCode::UsageLimitExceeded);
    assert!(error.message.contains("private"));

    let refused = serde_json::from_value(serde_json::json!({
        "status": "completed",
        "output": [{"type": "message", "content": [{"type": "refusal", "refusal": "Cannot help."}]}]
    }))
    .unwrap();
    assert_eq!(
        official_chat_response(refused).unwrap().content,
        "Cannot help."
    );

    let limited = serde_json::from_value(serde_json::json!({
        "status": "incomplete", "incomplete_details": {"reason": "max_output_tokens"},
        "output_text": "Partial text"
    }))
    .unwrap();
    let result = official_chat_response(limited).unwrap();
    assert_eq!(result.content, "Partial text");
    assert_eq!(result.finish_reason.as_deref(), Some("length"));
}

#[tokio::test]
async fn responses_streams_deliver_refusals_and_output_limit() {
    let sse = concat!(
        "data: {\"type\":\"response.refusal.delta\",\"output_index\":0,\"delta\":\"Cannot help.\"}\n\n",
        "data: {\"type\":\"response.incomplete\",\"response\":{\"incomplete_details\":{\"reason\":\"max_output_tokens\"},\"usage\":{\"input_tokens\":2,\"output_tokens\":3,\"total_tokens\":5}}}\n\n",
    );
    let mut text_stream = stream_with_contract(
        crate::http::ModelHttpResponse::test_response(http::Response::new(sse)),
        "OpenAI",
        ResponsesContract::Official,
    );
    assert_eq!(
        text_stream.next().await.unwrap().unwrap().delta,
        "Cannot help."
    );
    assert_eq!(
        text_stream
            .next()
            .await
            .unwrap()
            .unwrap()
            .finish_reason
            .as_deref(),
        Some("length")
    );
    assert!(text_stream.next().await.is_none());

    let mut blocks = model_blocks_with_contract(
        crate::http::ModelHttpResponse::test_response(http::Response::new(sse)),
        ResponsesModelBlocks::openai(),
        ResponsesContract::Official,
    );
    assert!(matches!(
        blocks.next().await.unwrap().unwrap(),
        ModelBlockStreamEvent::BlockStarted(_)
    ));
    assert!(matches!(
        blocks.next().await.unwrap().unwrap(),
        ModelBlockStreamEvent::BlockDelta { delta: ModelBlockDelta::AssistantText { delta }, .. }
            if delta == "Cannot help."
    ));
    assert!(matches!(
        blocks.next().await.unwrap().unwrap(),
        ModelBlockStreamEvent::BlockCompleted(_)
    ));
    assert!(matches!(
        blocks.next().await.unwrap().unwrap(),
        ModelBlockStreamEvent::Done { finish_reason, usage }
            if finish_reason.as_deref() == Some("length") && usage.as_ref().is_some_and(|usage| usage.total_tokens == 5)
    ));
    assert!(blocks.next().await.is_none());
}

#[tokio::test]
async fn responses_stream_prioritizes_quota_and_preserves_the_provider_message() {
    use talos_error::ErrorCode;
    for sse in [
        r#"data: {"type":"error","error":{"code":"unknown_code","type":"insufficient_quota","message":"Add credits."}}"#,
        r#"data: {"type":"response.failed","code":"server_overloaded","response":{"error":{"type":"insufficient_quota","message":"Add credits."}}}"#,
    ] {
        let sse = format!("{sse}\n\n");
        for contract in [ResponsesContract::Official, ResponsesContract::Compatible] {
            let mut blocks = model_blocks_with_contract(
                crate::http::ModelHttpResponse::test_response(http::Response::new(sse.clone())),
                ResponsesModelBlocks::openai(),
                contract,
            );
            let error = blocks.next().await.unwrap().unwrap_err();
            let message = error.to_api_error().message;
            assert_eq!(error.error_code(), ErrorCode::UsageLimitExceeded);
            assert!(
                message.contains("Type: insufficient_quota")
                    && message.contains("Message: Add credits."),
                "{message}"
            );
            let diagnostic = error.diagnostic_message();
            assert!(
                diagnostic.contains("upstream_code=insufficient_quota"),
                "{diagnostic}"
            );
            assert_eq!(diagnostic.matches("upstream_code=").count(), 1);
        }
    }
}

#[tokio::test]
async fn responses_stream_failure_retains_safe_diagnostics() {
    let sse = "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"server_error\",\"message\":\"private message\"}}}\n\n";
    let response = http::Response::builder()
        .header("x-request-id", "req-123")
        .body(sse)
        .unwrap();
    let mut blocks = model_blocks_with_contract(
        crate::http::ModelHttpResponse::test_response(response),
        ResponsesModelBlocks::openai(),
        ResponsesContract::Official,
    );
    let error = blocks.next().await.unwrap().unwrap_err();
    let diagnostic = error.diagnostic_message();
    for expected in [
        "upstream_request_id=req-123",
        "upstream_event=response.failed",
        "upstream_code=server_error",
    ] {
        assert!(
            diagnostic.contains(expected),
            "missing {expected}: {diagnostic}"
        );
    }
    assert_eq!(diagnostic.matches("upstream_code=").count(), 1);
    assert!(!diagnostic.contains("private message"));
    assert!(error.to_api_error().message.contains("server_error"));
}

#[tokio::test]
async fn responses_stream_diagnostics_reject_untrusted_fields() {
    let sse = "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"secret-code\",\"message\":\"private message\"}}}\n\n";
    for contract in [ResponsesContract::Official, ResponsesContract::Compatible] {
        let response = http::Response::builder()
            .header("x-request-id", "https://private.invalid/secret")
            .body(sse)
            .unwrap();
        let mut blocks = model_blocks_with_contract(
            crate::http::ModelHttpResponse::test_response(response),
            ResponsesModelBlocks::openai(),
            contract,
        );
        let error = blocks.next().await.unwrap().unwrap_err();
        let diagnostic = error.diagnostic_message();
        assert!(diagnostic.contains("upstream_event=response.failed"));
        assert!(diagnostic.contains("upstream_code=unrecognized"));
        for secret in ["secret-code", "private message", "private.invalid"] {
            assert!(!diagnostic.contains(secret));
        }
        assert!(error
            .to_api_error()
            .message
            .contains("Code: secret-code; Message: private message"));
        assert!(!error.to_api_error().message.contains("private.invalid"));
    }
}

#[tokio::test]
async fn responses_streams_preserve_typed_errors_and_reject_early_eof() {
    use talos_error::ErrorCode;

    for (sse, code, termination) in [
        (
            "data: {\"type\":\"error\",\"code\":\"rate_limit_exceeded\",\"message\":\"private\"}\n\n",
            ErrorCode::UsageLimitExceeded,
            None,
        ),
        (
            "data: {\"type\":\"response.in_progress\"}\n\n",
            ErrorCode::InternalError,
            Some("stream_termination=eof"),
        ),
        (
            "data: [DONE]\n\n",
            ErrorCode::InternalError,
            Some("stream_termination=premature_done_sentinel"),
        ),
    ] {
        let mut text = stream_with_contract(
            crate::http::ModelHttpResponse::test_response(http::Response::new(sse)),
            "OpenAI",
            ResponsesContract::Official,
        );
        let mut blocks = model_blocks_with_contract(
            crate::http::ModelHttpResponse::test_response(http::Response::new(sse)),
            ResponsesModelBlocks::openai(),
            ResponsesContract::Official,
        );
        for error in [
            text.next().await.unwrap().unwrap_err(),
            blocks.next().await.unwrap().unwrap_err(),
        ] {
            let api_error = error.to_api_error();
            assert_eq!(api_error.code, code);
            if termination.is_none() { assert!(api_error.message.contains("private")); }
            if let Some(termination) = termination {
                assert!(
                    error.diagnostic_message().contains(termination),
                    "expected {termination}, got {}",
                    error.diagnostic_message(),
                );
                assert_eq!(
                    api_error.message,
                    "The model response stream ended before a terminal event."
                );
            }
        }
        assert!(text.next().await.is_none());
        assert!(blocks.next().await.is_none());
    }
}

#[tokio::test]
async fn responses_tool_completion_reconciles_arguments_before_dispatch() {
    for (final_arguments, status, expected) in [
        (r#"{"n":42}"#, "completed", Some(r#"{"n":42}"#)),
        (r#"{"m":42}"#, "completed", None),
        (r#"{"n":"#, "incomplete", None),
    ] {
        let events = [
            serde_json::json!({"type":"response.output_item.added","output_index":0,
                "item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"echo","arguments":""}}),
            serde_json::json!({"type":"response.function_call_arguments.delta","output_index":0,"delta":"{\"n\":"}),
            serde_json::json!({"type":"response.output_item.done","output_index":0,
                "item":{"type":"function_call","arguments":final_arguments,"status":status}}),
            serde_json::json!({"type":"response.completed"}),
        ];
        let sse = events
            .iter()
            .map(|event| format!("data: {event}\n\n"))
            .collect::<String>();
        let mut blocks = model_blocks_with_contract(
            crate::http::ModelHttpResponse::test_response(http::Response::new(sse)),
            ResponsesModelBlocks::openai(),
            ResponsesContract::Official,
        );
        let mut arguments = String::new();
        let mut completed = false;
        let mut error = None;
        while let Some(event) = blocks.next().await {
            match event {
                Ok(ModelBlockStreamEvent::BlockDelta {
                    delta: ModelBlockDelta::ToolArguments { delta },
                    ..
                }) => {
                    arguments.push_str(&delta);
                }
                Ok(ModelBlockStreamEvent::BlockCompleted(_)) => completed = true,
                Err(failure) => error = Some(failure),
                _ => {}
            }
        }
        assert_eq!(completed.then_some(arguments.as_str()), expected);
        assert_eq!(error.is_some(), expected.is_none());
    }
}

#[test]
fn compatible_responses_keep_existing_json_status_and_ignore_unknown_terminal_metadata() {
    let response = serde_json::from_value(serde_json::json!({
        "status":"incomplete",
        "output_text":"Partial text",
        "error":"provider-specific metadata",
        "incomplete_details":{"reason":"max_output_tokens"},
    }))
    .unwrap();
    let mapped = chat_response(response).unwrap();
    assert_eq!(mapped.content, "Partial text");
    assert_eq!(mapped.finish_reason.as_deref(), Some("incomplete"));
}

#[tokio::test]
async fn compatible_responses_keep_streamed_tool_arguments_and_done_sentinel() {
    let sse = concat!(
        "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"call_id\":\"call_1\",\"name\":\"echo\"}}\n\n",
        "data: {\"type\":\"response.function_call_arguments.delta\",\"output_index\":0,\"item_id\":\"fc_1\",\"delta\":\"{\\\"n\\\":42}\"}\n\n",
        "data: {\"type\":\"response.function_call_arguments.done\",\"output_index\":0,\"arguments\":\"{ \\\"n\\\": 42 }\"}\n\n",
        "data: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"arguments\":\"{ \\\"n\\\": 42 }\"}}\n\n",
        "data: [DONE]\n\n",
    );
    let mut blocks = model_blocks(
        crate::http::ModelHttpResponse::test_response(http::Response::new(sse)),
        ResponsesModelBlocks::openrouter(),
    );
    let mut arguments = String::new();
    let mut call_id = None;
    let mut finished = false;
    while let Some(event) = blocks.next().await {
        match event.unwrap() {
            ModelBlockStreamEvent::BlockStarted(block) => {
                call_id = block.tool_call.and_then(|tool| tool.call_id);
            }
            ModelBlockStreamEvent::BlockDelta {
                delta: ModelBlockDelta::ToolArguments { delta },
                ..
            } => arguments.push_str(&delta),
            ModelBlockStreamEvent::Done { finish_reason, .. } => {
                finished = finish_reason.as_deref() == Some("stop")
            }
            _ => {}
        }
    }
    assert_eq!(arguments, r#"{"n":42}"#);
    assert_eq!(call_id.as_deref(), Some("call_1"));
    assert!(finished);

    let mut text = stream(
        crate::http::ModelHttpResponse::test_response(http::Response::new(
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Partial\"}\n\n",
        )),
        "compatible",
    );
    assert_eq!(text.next().await.unwrap().unwrap().delta, "Partial");
    assert!(text.next().await.is_none());
}

#[tokio::test]
async fn responses_reconcile_parts_items_and_terminal_output_without_duplicates() {
    let events = [
        serde_json::json!({"type":"response.reasoning_summary_text.delta","item_id":"rs_1","summary_index":0,"delta":"Th"}),
        serde_json::json!({"type":"response.reasoning_summary_part.done","item_id":"rs_1","summary_index":0,"part":{"type":"summary_text","text":"Think"}}),
        serde_json::json!({"type":"response.output_item.done","output_index":0,"item":{"id":"rs_1","type":"reasoning","summary":[{"type":"summary_text","text":"Think"},{"type":"summary_text","text":" before acting"}],"encrypted_content":"opaque"}}),
        serde_json::json!({"type":"response.output_item.added","output_index":1,"item":{"id":"msg_1","type":"message","phase":"commentary"}}),
        serde_json::json!({"type":"response.output_text.delta","item_id":"msg_1","content_index":0,"delta":"Work"}),
        serde_json::json!({"type":"response.output_text.done","item_id":"msg_1","content_index":0,"text":"Working"}),
        serde_json::json!({"type":"response.output_item.done","output_index":1,"item":{"id":"msg_1","type":"message","phase":"commentary","content":[{"type":"output_text","text":"Working"}],"summary":[{"type":"summary_text","text":"Unrelated message metadata"}]}}),
        serde_json::json!({"type":"response.completed","response":{"status":"completed","output":[
            {"id":"rs_1","type":"reasoning","summary":[{"type":"summary_text","text":"Think"},{"type":"summary_text","text":" before acting"}],"encrypted_content":"opaque"},
            {"id":"msg_1","type":"message","phase":"commentary","content":[{"type":"output_text","text":"Working"}]},
            {"id":"msg_2","type":"message","phase":"final_answer","content":[{"type":"output_text","text":"Done."},{"type":"refusal","refusal":"I skipped one part."}]}
        ],"usage":{"input_tokens":9,"output_tokens":7,"total_tokens":16,"input_tokens_details":{"cached_tokens":3},"output_tokens_details":{"reasoning_tokens":4}}}}),
    ];
    for contract in [ResponsesContract::Official, ResponsesContract::Compatible] {
        let summary = collect_summary(model_blocks_with_contract(
            test_sse(&events),
            ResponsesModelBlocks::openai(),
            contract,
        ))
        .await;
        assert_eq!(summary.reasoning, "Think before acting");
        let output = summary.finished_reasoning.unwrap();
        assert_eq!(output.display_text(), summary.reasoning);
        let Some(ReasoningContinuation::Blocks(continuation)) = output.continuation else {
            panic!("expected structured reasoning continuation");
        };
        assert_eq!(continuation.len(), 3);
        assert_eq!(summary.text, "WorkingDone.I skipped one part.");
        assert_eq!(
            summary.phases,
            [ModelOutputPhase::Commentary, ModelOutputPhase::FinalAnswer]
        );
        assert_eq!(summary.completions, 3);
        let usage = summary.finish_usage.unwrap();
        assert_eq!(usage.total_tokens, 16);
        assert_eq!(usage.completion_tokens, 7);
        assert_eq!(usage.reasoning_tokens, Some(4));
        assert_eq!(usage.cache_read_input_tokens, Some(3));

        let full_text =
            collect_chat_text(stream_with_contract(test_sse(&events), "fixture", contract))
                .await
                .unwrap();
        assert_eq!(full_text, summary.text);
    }
}

#[tokio::test]
async fn responses_preserve_id_only_calls_and_wait_for_late_tool_metadata() {
    let events = [
        serde_json::json!({"type":"response.function_call_arguments.delta","item_id":"fc_1","delta":"{\"n\":"}),
        serde_json::json!({"type":"response.output_item.done","item":{"id":"fc_1","type":"function_call","call_id":"call_1","name":"first","arguments":"{\"n\":1}"}}),
        serde_json::json!({"type":"response.function_call_arguments.done","item_id":"fc_2","arguments":"{\"n\":2}"}),
        serde_json::json!({"type":"response.completed","response":{"output":[
            {"id":"fc_1","type":"function_call","call_id":"call_1","name":"first","arguments":"{\"n\":1}"},
            {"id":"fc_2","type":"function_call","call_id":"call_2","name":"second","arguments":{"n":2}}
        ]}}),
    ];
    let summary = collect_summary(model_blocks(
        test_sse(&events),
        ResponsesModelBlocks::openrouter(),
    ))
    .await;
    assert_eq!(
        summary
            .calls
            .into_iter()
            .map(|(idx, call_id, name, _)| (idx, call_id, name.unwrap()))
            .collect::<Vec<_>>(),
        [
            (0, "call_1".into(), "first".into()),
            (1, "call_2".into(), "second".into())
        ]
    );
    assert_eq!(summary.completed_arguments, [r#"{"n":1}"#, r#"{"n":2}"#]);
}

#[tokio::test]
async fn compatible_responses_preserve_typed_provider_errors_and_cancellation() {
    use talos_error::ErrorCode;

    for (sse, expected) in [
        (
            "event: error\ndata: {\"code\":\"rate_limit_exceeded\",\"message\":\"private\"}\n\n",
            ErrorCode::UsageLimitExceeded,
        ),
        (
            "data: {\"type\":\"response.cancelled\"}\n\n",
            ErrorCode::Cancelled,
        ),
    ] {
        let response = crate::http::ModelHttpResponse::test_response(http::Response::new(sse));
        let mut blocks = model_blocks(response, ResponsesModelBlocks::openrouter());
        let error = blocks.next().await.unwrap().unwrap_err().to_api_error();
        assert_eq!(error.code, expected);
        if expected == ErrorCode::UsageLimitExceeded {
            assert!(error.message.contains("private"));
        }
        assert!(blocks.next().await.is_none());
    }
}

#[tokio::test]
async fn responses_keep_late_reasoning_in_continuation_after_explicit_final_answer() {
    let events = [
        serde_json::json!({"type":"response.output_item.added","output_index":1,"item":{"type":"message","id":"msg_1","phase":"final_answer"}}),
        serde_json::json!({"type":"response.output_text.delta","output_index":1,"delta":"Answer"}),
        serde_json::json!({"type":"response.completed","response":{"output":[
            {"type":"reasoning","id":"rs_1","summary":[{"type":"summary_text","text":"Checked"}],"encrypted_content":"opaque"},
            {"type":"message","id":"msg_1","phase":"final_answer","content":[{"type":"output_text","text":"Answer"}]}
        ]}}),
    ];
    let sse = events
        .iter()
        .map(|event| format!("data: {event}\n\n"))
        .collect::<String>();
    let response = crate::http::ModelHttpResponse::test_response(http::Response::new(sse));
    let mut stream = model_blocks_with_contract(
        response,
        ResponsesModelBlocks::openai(),
        ResponsesContract::Official,
    );
    let mut output = None;
    while let Some(event) = stream.next().await {
        match event.unwrap() {
            ModelBlockStreamEvent::BlockStarted(block) => {
                assert_eq!(block.kind, ModelBlockKind::AssistantText)
            }
            ModelBlockStreamEvent::ReasoningCompleted { output: reasoning } => {
                output = Some(reasoning)
            }
            _ => {}
        }
    }
    let output = output.unwrap();
    assert_eq!(output.display_text(), "");
    assert!(
        matches!(output.continuation, Some(ReasoningContinuation::Blocks(blocks)) if blocks.len() == 2)
    );
}

#[tokio::test]
async fn responses_commits_phase_from_item_done_or_terminal_snapshot() {
    for phase_on_item_done in [false, true] {
        let added = serde_json::json!({"type":"response.output_item.added","output_index":0,"item":{"id":"msg_1","type":"message","phase":null}});
        let delta = serde_json::json!({"type":"response.output_text.delta","output_index":0,"item_id":"msg_1","delta":"Working"});
        let mut completed_item = serde_json::json!({"id":"msg_1","type":"message","content":[{"type":"output_text","text":"Working"}]});
        if phase_on_item_done {
            completed_item["phase"] = serde_json::json!("commentary");
        }
        let item_done = serde_json::json!({"type":"response.output_item.done","output_index":0,"item":completed_item});
        completed_item["phase"] = serde_json::json!("commentary");
        let terminal =
            serde_json::json!({"type":"response.completed","response":{"output":[completed_item]}});
        let body = [added, delta, item_done, terminal]
            .iter()
            .map(|event| format!("data: {event}\n\n"))
            .collect::<String>();
        for contract in [ResponsesContract::Official, ResponsesContract::Compatible] {
            let response =
                crate::http::ModelHttpResponse::test_response(http::Response::new(body.clone()));
            let mut stream =
                model_blocks_with_contract(response, ResponsesModelBlocks::openai(), contract);
            let Some(Ok(ModelBlockStreamEvent::BlockStarted(started))) = stream.next().await else {
                panic!("assistant block should start pending");
            };
            assert_eq!(started.output_phase, ModelOutputPhase::Unknown);
            assert!(matches!(
                stream.next().await.unwrap().unwrap(),
                ModelBlockStreamEvent::BlockDelta { .. }
            ));
            let mut observed = Vec::new();
            while let Some(event) = stream.next().await {
                match event.unwrap() {
                    ModelBlockStreamEvent::AssistantTextPhase {
                        model_item_id,
                        phase,
                    } => {
                        assert_eq!(model_item_id, started.model_item_id);
                        assert_eq!(phase, ModelOutputPhase::Commentary);
                        observed.push("phase");
                    }
                    ModelBlockStreamEvent::BlockCompleted(completed) => {
                        assert_eq!(completed.model_item_id, started.model_item_id);
                        observed.push("complete");
                    }
                    ModelBlockStreamEvent::Done { .. } => observed.push("done"),
                    other => panic!("unexpected event: {other:?}"),
                }
            }
            let expected = if phase_on_item_done {
                ["phase", "complete", "done"]
            } else {
                ["complete", "phase", "done"]
            };
            assert_eq!(observed, expected);
        }
    }
}

#[tokio::test]
async fn official_responses_preserve_explicit_terminal_status_over_error_fields_and_sse_edges() {
    use crate::http::ModelHttpResponse;
    use crate::test_support::{
        assert_invalid_sse_json, assert_text_delta, collect_model_events, post_test_json,
        MockHttpServer, MockResponse,
    };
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
        let server = MockHttpServer::start(vec![MockResponse::json(body)]).await;
        let response: ModelHttpResponse = post_test_json(
            server.url_with_path("responses"),
            crate::LlmProtocol::Responses,
            false,
        )
        .await;
        let context = response.request_context();
        let parsed = response.json("OpenAI response decoding").await.unwrap();
        let error = official_chat_response(parsed)
            .map_err(|error| error.context(context))
            .unwrap_err();
        assert_eq!(error.error_code(), expected_code);
        assert!(error
            .diagnostic_message()
            .contains(&format!("upstream_status={expected_status}")));
        assert_eq!(server.finish().await.len(), 1);
    }

    let body = r#"{"status":"incomplete","incomplete_details":{"reason":"max_output_tokens"},"error":{"code":"insufficient_quota"}}"#;
    let response = official_chat_response(serde_json::from_str(body).unwrap()).unwrap();
    assert_eq!(response.finish_reason.as_deref(), Some("length"));

    let split_server = MockHttpServer::start(vec![MockResponse::sse_chunks(vec![
        r#"data: {"type":"response.output_text.delta","output_index":0,"delta":"he"#.to_string(),
        "llo\"}\n\n".to_string(),
        "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[]}}\n\n".to_string(),
    ])])
    .await;
    let events = collect_model_events(model_blocks_with_contract(
        post_test_json(split_server.url(), crate::LlmProtocol::Responses, true).await,
        ResponsesModelBlocks::openai(),
        ResponsesContract::Official,
    ))
    .await;
    assert_text_delta(&events, "openai-response-0-text", "hello");

    assert_invalid_sse_json(|url| async move {
        model_blocks_with_contract(
            post_test_json(url, crate::LlmProtocol::Responses, true).await,
            ResponsesModelBlocks::openai(),
            ResponsesContract::Official,
        )
    })
    .await;
}
