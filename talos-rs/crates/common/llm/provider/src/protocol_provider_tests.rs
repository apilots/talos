use super::*;
use crate::test_support::{collect_chat_text, MockHttpServer, MockResponse};
use crate::ModelBlockDelta;
use crate::{
    apply_thinking_selection, ChatMessage, FunctionCall, ModelBlockStreamEvent, ReasoningBlock,
    ReasoningContinuation, ReasoningEffort, ReasoningEncryptedBlock, ReasoningOutput,
    ReasoningTextBlock,
};
use serde_json::json;

fn provider(protocol: LlmProtocol, replay: ReasoningReplay) -> ProtocolProvider {
    let config: ProviderConfig = serde_json::from_value(json!({
        "base_url":"http://127.0.0.1:9/private-prefix/v1", "models":[{"id":"same-model","reasoning":true,"reasoning_efforts":["light","medium","high","xhigh","max"],"reasoning_replay":replay}]
    })).unwrap();
    ProtocolProvider::new("user-connection", protocol, &config, "same-model").unwrap()
}

fn tool_history(continuation: ReasoningContinuation) -> ChatRequest {
    ChatRequest::builder()
        .model("same-model")
        .messages(vec![
            ChatMessage::user("use echo"),
            ChatMessage::assistant_with_tool_calls(
                "",
                vec![FunctionCall::new("call-1", "echo", json!({"text":"hello"}))],
            )
            .with_reasoning_continuation(continuation),
            ChatMessage::tool("call-1", "echo", "hello"),
        ])
        .build()
}

#[test]
fn chat_replay_policies_change_only_outgoing_reasoning_and_preserve_tool_history() {
    let request = tool_history(ReasoningContinuation::Text("private thought".into()));
    let canonical = request.messages.clone();
    assert!(chat::request(
        request.clone(),
        false,
        chat::ChatCompletionRequestOptions::default()
    )
    .is_err());
    for (replay, field) in [
        (ReasoningReplay::ProtocolDefault, Some("reasoning")),
        (ReasoningReplay::Reasoning, Some("reasoning")),
        (ReasoningReplay::ReasoningContent, Some("reasoning_content")),
        (ReasoningReplay::Omit, None),
    ] {
        let provider = provider(LlmProtocol::Chat, replay);
        let bound = provider.bind_request(request.clone()).unwrap();
        assert_eq!(
            bound.messages[1].reasoning_continuation,
            field.map(|_| ReasoningContinuation::Text("private thought".into()))
        );
        assert_eq!(
            provider.bind_request(bound.clone()).unwrap().messages,
            bound.messages
        );
        let (_, body) = provider.body(bound, false).unwrap();
        let mut assistant = body["messages"][1].clone();
        if let Some(field) = field {
            assert_eq!(
                assistant.as_object_mut().unwrap().remove(field),
                Some(json!("private thought"))
            );
        }
        assert_eq!(
            assistant,
            json!({"role":"assistant","content":"","tool_calls":[{"id":"call-1","type":"function","function":{"name":"echo","arguments":"{\"text\":\"hello\"}"}}]})
        );
        assert_eq!(
            body["messages"][2],
            json!({"role":"tool","content":"hello","tool_call_id":"call-1","name":"echo"})
        );
        assert_eq!(request.messages, canonical);
    }
    let opaque = tool_history(ReasoningContinuation::Blocks(vec![
        ReasoningBlock::Encrypted(ReasoningEncryptedBlock {
            provider_item_id: None,
            provider_index: None,
            data: "opaque".into(),
            format: None,
        }),
    ]));
    assert!(
        provider(LlmProtocol::Chat, ReasoningReplay::ProtocolDefault)
            .body(opaque.clone(), false)
            .is_err()
    );
    assert!(provider(LlmProtocol::Chat, ReasoningReplay::Omit)
        .body(opaque, false)
        .is_ok());
}

#[test]
fn thinking_switches_and_effort_are_serialized_independently() {
    for protocol in [
        LlmProtocol::Chat,
        LlmProtocol::Responses,
        LlmProtocol::Messages,
    ] {
        for effort in [
            None,
            Some(ReasoningEffort::XHigh),
            Some(ReasoningEffort::Max),
        ] {
            let expected = match effort {
                Some(ReasoningEffort::Max) => "max",
                Some(_) => "xhigh",
                None => "none",
            };
            let mut request = ChatRequest::new_user("hello", "same-model");
            request.reasoning_effort = effort;
            let (_, body) = provider(protocol, ReasoningReplay::ProtocolDefault)
                .body(request.clone(), false)
                .unwrap();
            match protocol {
                LlmProtocol::Chat => assert_eq!(body["reasoning_effort"], expected),
                LlmProtocol::Responses => assert_eq!(body["reasoning"]["effort"], expected),
                LlmProtocol::Messages => {
                    assert_eq!(
                        body["thinking"],
                        json!({"type":if effort.is_some(){"adaptive"}else{"disabled"}})
                    );
                    assert_eq!(
                        body.get("output_config"),
                        effort.map(|_| json!({"effort":expected})).as_ref()
                    );
                }
            }
            request.request_parameters =
                serde_json::from_value(json!({"temperature":0.42,"custom":{"nested":[1,false]}}))
                    .unwrap();
            let (_, body) = provider(protocol, ReasoningReplay::ProtocolDefault)
                .body(request, false)
                .unwrap();
            assert_eq!(body["temperature"], 0.42);
            assert_eq!(body["custom"], json!({"nested":[1,false]}));
        }
    }
    for key in ["enable_thinking", "chat_template_kwargs"] {
        let mut request = ChatRequest::new_user("hello", "same-model");
        request.reasoning_effort = Some(ReasoningEffort::High);
        request.request_parameters = if key == "enable_thinking" {
            serde_json::from_value(json!({"enable_thinking":true})).unwrap()
        } else {
            serde_json::from_value(
                json!({"chat_template_kwargs":{"enable_thinking":true,"other":7}}),
            )
            .unwrap()
        };
        let (_, body) = provider(LlmProtocol::Chat, ReasoningReplay::ProtocolDefault)
            .body(request, false)
            .unwrap();
        assert_eq!(body["reasoning_effort"], "high");
    }
    for enabled in [false, true] {
        let mut request = ChatRequest::new_user("hello", "same-model");
        request.reasoning_effort = enabled.then_some(ReasoningEffort::High);
        request.request_parameters=serde_json::from_value(json!({"thinking":{"type":"enabled","budget_tokens":2048},"output_config":{"effort":"low"}})).unwrap();
        apply_thinking_selection(&mut request.request_parameters, enabled);
        let (_, body) = provider(LlmProtocol::Messages, ReasoningReplay::ProtocolDefault)
            .body(request, false)
            .unwrap();
        assert_eq!(
            body["thinking"],
            if enabled {
                json!({"type":"enabled","budget_tokens":2048})
            } else {
                json!({"type":"disabled"})
            }
        );
        assert_eq!(body["output_config"], json!({"effort":"low"}));
    }
}

#[test]
fn structured_messages_and_responses_continuations_retain_signatures_and_identity() {
    let signed = tool_history(ReasoningContinuation::Blocks(vec![ReasoningBlock::Text(
        ReasoningTextBlock {
            provider_item_id: None,
            provider_index: Some(0),
            text: "thought".into(),
            signature: Some("signature".into()),
            format: None,
        },
    )]));
    let (_, body) = provider(LlmProtocol::Messages, ReasoningReplay::ProtocolDefault)
        .body(signed, false)
        .unwrap();
    assert_eq!(
        body["messages"][1]["content"][0],
        json!({"type":"thinking","thinking":"thought","signature":"signature"})
    );
    assert_eq!(body["messages"][1]["content"][1]["id"], "call-1");
    assert_eq!(body["messages"][2]["content"][0]["tool_use_id"], "call-1");
    let opaque = tool_history(ReasoningContinuation::Blocks(vec![
        ReasoningBlock::Encrypted(ReasoningEncryptedBlock {
            provider_item_id: Some("rs-1".into()),
            provider_index: Some(0),
            data: "encrypted".into(),
            format: Some("openai-responses-v1".into()),
        }),
    ]));
    let (_, body) = provider(LlmProtocol::Responses, ReasoningReplay::ProtocolDefault)
        .body(opaque, false)
        .unwrap();
    assert_eq!(body["input"][1]["id"], "rs-1");
    assert_eq!(body["input"][1]["encrypted_content"], "encrypted");
    assert_eq!(body["input"][2]["call_id"], "call-1");
    assert_eq!(body["input"][3]["call_id"], "call-1");
}

#[test]
fn inline_text_files_keep_their_names_and_bytes_alongside_images() {
    use crate::AttachmentKind::{File, Image};
    let attachments = vec![
        Attachment::new(Image, "pixel.png", "image/png", (&[1u8, 2, 3][..]).into()),
        Attachment::new(File, "main.rs", "text/plain", "let π = 3;\r\n".into()),
        Attachment::new(File, "note.md", "text/markdown", "# hi".into()),
        Attachment::new(File, "data.json", "application/json", "{}".into()),
    ];
    let request = ChatRequest::builder()
        .model("same-model")
        .messages(vec![ChatMessage::user_with_attachments(
            "inspect",
            attachments,
        )
        .unwrap()])
        .build();
    let body = |protocol| {
        provider(protocol, ReasoningReplay::ProtocolDefault).body(request.clone(), false)
    };
    let (_, chat) = body(LlmProtocol::Chat).unwrap();
    let (_, responses) = body(LlmProtocol::Responses).unwrap();
    let chat = chat["messages"][0]["content"].as_array().unwrap();
    let responses = responses["input"][0]["content"].as_array().unwrap();
    assert_eq!(chat.len(), 5);
    assert_eq!(responses.len(), 5);
    assert_eq!(chat[0]["text"], "inspect");
    assert_eq!(responses[0]["text"], "inspect");
    assert_eq!(chat[1]["image_url"]["url"], "data:image/png;base64,AQID");
    assert_eq!(responses[1]["image_url"], "data:image/png;base64,AQID");
    for (index, filename, data) in [
        (2, "main.rs", "data:text/plain;base64,bGV0IM+AID0gMzsNCg=="),
        (3, "note.md", "data:text/markdown;base64,IyBoaQ=="),
        (4, "data.json", "data:application/json;base64,e30="),
    ] {
        assert_eq!(
            chat[index],
            json!({"type":"file","file":{"filename":filename,"file_data":data}})
        );
        assert_eq!(
            responses[index],
            json!({"type":"input_file","filename":filename,"file_data":data})
        );
    }
    assert_eq!(
        body(LlmProtocol::Messages).unwrap_err().error_code(),
        ErrorCode::UnsupportedMediaType
    );
}

#[test]
fn inline_text_files_reject_binary_content_and_unknown_media_types() {
    let chat = provider(LlmProtocol::Chat, ReasoningReplay::ProtocolDefault);
    for (mime, bytes) in [
        ("text/plain", &b"hello\xff"[..]),
        ("text/markdown", b"# hello\0"),
        ("application/json", b"{}\x01"),
        ("application/octet-stream", b"text"),
        ("text/unknown", b"text"),
    ] {
        let file = Attachment::new(crate::AttachmentKind::File, "note.txt", mime, bytes.into());
        assert_eq!(
            chat.validate_attachments("same-model", &[file])
                .unwrap_err()
                .error_code(),
            ErrorCode::UnsupportedMediaType
        );
    }
}

async fn capture(replies: Vec<(&'static str, String)>) -> (String, MockHttpServer) {
    let replies = replies
        .into_iter()
        .map(|(content_type, body)| MockResponse::status("200 OK", content_type, body))
        .collect();
    let server = MockHttpServer::start(replies).await;
    (server.url_with_path("gateway/v1"), server)
}

#[tokio::test]
async fn three_protocols_use_real_http_nonstream_stream_tools_and_protocol_auth() {
    for protocol in [
        LlmProtocol::Chat,
        LlmProtocol::Responses,
        LlmProtocol::Messages,
    ] {
        let (response,sse,endpoint)=match protocol {
            LlmProtocol::Chat=>(json!({"model":"same-model","choices":[{"message":{"content":"","reasoning":"thought","tool_calls":[{"id":"call-1","type":"function","function":{"name":"echo","arguments":"{\"text\":\"hello\"}"}}]},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":1,"completion_tokens":2,"total_tokens":3}}),
            "data: {\"choices\":[{\"delta\":{\"content\":\"OK\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".to_owned(),"chat/completions"),
            LlmProtocol::Responses=>(json!({"model":"same-model","output":[{"type":"reasoning","id":"rs-1","encrypted_content":"opaque","summary":[{"type":"summary_text","text":"thought"}]},{"type":"function_call","id":"fc-1","call_id":"call-1","name":"echo","arguments":"{\"text\":\"hello\"}"}],"status":"completed"}),
            concat!(
                "event: response.output_text.delta\ndata: {\"item_id\":\"msg-1\",\"delta\":\"O\"}\n\n",
                "event: response.completed\ndata: {\"response\":{\"status\":\"completed\",\"output\":[{\"id\":\"msg-1\",\"type\":\"message\",\"content\":[{\"type\":\"output_text\",\"text\":\"OK\"}]}]}}\n\n",
            ).to_owned(),"responses"),
            LlmProtocol::Messages=>(json!({"model":"same-model","content":[{"type":"thinking","thinking":"thought","signature":"signed"},{"type":"tool_use","id":"call-1","name":"echo","input":{"text":"hello"}}],"stop_reason":"tool_use","usage":{"input_tokens":1,"output_tokens":2}}),
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"OK\"}}\n\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\ndata: {\"type\":\"message_stop\"}\n\n".to_owned(),"messages"),
        };
        let terminal = match protocol {
            LlmProtocol::Chat => {
                json!({"model":"same-model","choices":[{"message":{"content":"OK"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}})
            }
            LlmProtocol::Responses => {
                json!({"model":"same-model","output_text":"OK","output":[],"status":"completed"})
            }
            LlmProtocol::Messages => {
                json!({"model":"same-model","content":[{"type":"text","text":"OK"}],"stop_reason":"end_turn","usage":{"input_tokens":1,"output_tokens":1}})
            }
        };
        let (url, server) = capture(vec![
            ("application/json", response.to_string()),
            ("application/json", terminal.to_string()),
            ("text/event-stream", sse.clone()),
            ("text/event-stream", sse),
        ])
        .await;
        let config: ProviderConfig = serde_json::from_value(
            json!({"base_url":url,"api_key":"loopback-only-key","models":[{"id":"same-model"}]}),
        )
        .unwrap();
        let provider =
            ProtocolProvider::new("custom-service", protocol, &config, "same-model").unwrap();
        let first = provider
            .chat_with_tools(ChatRequest::new_user("hello", "same-model"))
            .await
            .unwrap();
        assert_eq!(first.tool_calls.as_ref().unwrap()[0].id, "call-1");
        let followup = tool_history(first.reasoning.continuation.unwrap());
        let terminal = provider.chat_with_tools(followup.clone()).await.unwrap();
        assert_eq!(terminal.content, "OK");
        assert!(!terminal.has_tool_calls());
        let mut blocks = provider
            .stream_model_blocks(followup.clone())
            .await
            .unwrap();
        let mut done = false;
        let mut block_text = String::new();
        while let Some(event) = blocks.next().await {
            match event.unwrap() {
                ModelBlockStreamEvent::Done { .. } => done = true,
                ModelBlockStreamEvent::BlockDelta {
                    delta: ModelBlockDelta::AssistantText { delta },
                    ..
                } => block_text.push_str(&delta),
                _ => {}
            }
        }
        assert!(done);
        assert_eq!(block_text, "OK");
        let text = collect_chat_text(provider.stream(followup).await.unwrap())
            .await
            .unwrap();
        assert_eq!(text, "OK");
        let requests = server.finish().await;
        assert_eq!(requests.len(), 4);
        let input_key = if protocol == LlmProtocol::Responses {
            "input"
        } else {
            "messages"
        };
        assert_eq!(requests[1].1[input_key], requests[2].1[input_key]);
        assert_eq!(requests[1].1[input_key], requests[3].1[input_key]);
        for (headers, body) in &requests {
            assert!(headers.starts_with(&format!("POST /gateway/v1/{endpoint} ")));
            assert_eq!(body["model"], "same-model");
            let headers = headers.to_ascii_lowercase();
            if protocol == LlmProtocol::Messages {
                assert!(headers.contains("x-api-key: loopback-only-key"));
                assert!(headers.contains("anthropic-version: 2023-06-01"));
                assert!(!headers.contains("authorization:"));
            } else {
                assert!(headers.contains("authorization: bearer loopback-only-key"));
                assert!(!headers.contains("x-api-key:"));
            }
        }
        match protocol {
            LlmProtocol::Chat => {
                assert_eq!(requests[1].1["messages"][1]["reasoning"], "thought");
                assert_eq!(requests[1].1["messages"][2]["tool_call_id"], "call-1");
            }
            LlmProtocol::Messages => {
                assert_eq!(
                    requests[1].1["messages"][1]["content"][0]["signature"],
                    "signed"
                );
                assert_eq!(
                    requests[1].1["messages"][2]["content"][0]["tool_use_id"],
                    "call-1"
                );
            }
            LlmProtocol::Responses => {
                assert_eq!(requests[1].1["input"][1]["encrypted_content"], "opaque");
                assert_eq!(requests[1].1["input"][3]["call_id"], "call-1");
            }
        }
    }
}

#[test]
fn unconfigured_reasoning_capability_does_not_inject_thinking_into_any_protocol() {
    for protocol in [
        LlmProtocol::Chat,
        LlmProtocol::Messages,
        LlmProtocol::Responses,
    ] {
        let config: ProviderConfig = serde_json::from_value(json!({"base_url":"http://127.0.0.1:9/v1","models":[{"id":"opaque-7f82","reasoning":false}]})).unwrap();
        let provider =
            ProtocolProvider::new("opaque-service", protocol, &config, "opaque-7f82").unwrap();
        let request = ChatRequest::new_user("hello", "opaque-7f82");
        let (_, body) = provider.body(request, false).unwrap();
        for key in [
            "reasoning",
            "reasoning_effort",
            "thinking",
            "output_config",
            "include",
        ] {
            assert!(body.get(key).is_none(), "{protocol} injected {key}");
        }
        let headers = provider.headers().unwrap();
        assert!(!headers.contains_key("authorization"));
        assert!(!headers.contains_key("x-api-key"));
        if protocol == LlmProtocol::Messages {
            assert_eq!(headers["anthropic-version"], "2023-06-01");
        }
    }
}

#[test]
fn responses_thinking_switch_does_not_suppress_effort() {
    let mut request = ChatRequest::new_user("hello", "same-model");
    request.reasoning_effort = Some(ReasoningEffort::High);
    request.request_parameters =
        serde_json::from_value(json!({"chat_template_kwargs":{"enable_thinking":true}})).unwrap();
    let (_, body) = provider(LlmProtocol::Responses, ReasoningReplay::ProtocolDefault)
        .body(request, false)
        .unwrap();
    assert_eq!(body["reasoning"], json!({"effort":"high"}));
    assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
    assert_eq!(
        body["chat_template_kwargs"],
        json!({"enable_thinking":true})
    );
}

#[tokio::test]
async fn streamed_chat_reasoning_survives_tool_continuation_for_every_replay_policy() {
    let sse = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"stream thought\"}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call-1\",\"type\":\"function\",\"function\":{\"name\":\"echo\",\"arguments\":\"{\\\"text\\\":\\\"hello\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    let terminal = json!({"model":"opaque-7f82","choices":[{"message":{"content":"OK"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}).to_string();
    for (replay, field) in [
        (ReasoningReplay::ProtocolDefault, Some("reasoning")),
        (ReasoningReplay::Reasoning, Some("reasoning")),
        (ReasoningReplay::ReasoningContent, Some("reasoning_content")),
        (ReasoningReplay::Omit, None),
    ] {
        let (url, server) = capture(vec![
            ("text/event-stream", sse.to_owned()),
            ("application/json", terminal.clone()),
        ])
        .await;
        let config: ProviderConfig = serde_json::from_value(json!({"base_url":url,"models":[{"id":"same-model","reasoning":true,"reasoning_replay":replay}]})).unwrap();
        let provider =
            ProtocolProvider::new("opaque-service", LlmProtocol::Chat, &config, "same-model")
                .unwrap();
        let mut stream = provider
            .stream_model_blocks(ChatRequest::new_user("hello", "same-model"))
            .await
            .unwrap();
        let mut reasoning = None;
        let mut tool_seen = false;
        while let Some(event) = stream.next().await {
            match event.unwrap() {
                ModelBlockStreamEvent::ReasoningCompleted { output } => {
                    assert_eq!(output.display_text(), "stream thought");
                    reasoning = output.continuation;
                }
                ModelBlockStreamEvent::BlockStarted(block)
                    if block.kind == crate::ModelBlockKind::ToolCall =>
                {
                    assert_eq!(block.tool_call.unwrap().call_id.as_deref(), Some("call-1"));
                    tool_seen = true;
                }
                _ => {}
            }
        }
        assert!(tool_seen);
        provider
            .chat_with_tools(tool_history(
                reasoning.expect("stream reasoning must remain canonical, including Omit policy"),
            ))
            .await
            .unwrap();
        let requests = server.finish().await;
        let assistant = &requests[1].1["messages"][1];
        for key in ["reasoning", "reasoning_content"] {
            assert_eq!(
                assistant.get(key).cloned(),
                if Some(key) == field {
                    Some(json!("stream thought"))
                } else {
                    None
                }
            );
        }
        assert_eq!(assistant["tool_calls"][0]["id"], "call-1");
        assert_eq!(requests[1].1["messages"][2]["tool_call_id"], "call-1");
    }
}

async fn stream_reasoning_output(connection: &ProtocolProvider) -> ReasoningOutput {
    let mut stream = connection
        .stream_model_blocks(ChatRequest::new_user("hello", "same-model"))
        .await
        .unwrap();
    let mut reasoning = None;
    while let Some(event) = stream.next().await {
        if let ModelBlockStreamEvent::ReasoningCompleted { output } = event.unwrap() {
            reasoning = Some(output);
        }
    }
    reasoning.expect("stream reasoning must reach canonical output")
}

fn chat_connection(url: &str, replay: ReasoningReplay) -> ProtocolProvider {
    let config: ProviderConfig = serde_json::from_value(
        json!({"base_url":url,"models":[{"id":"same-model","reasoning":true,"reasoning_replay":replay}]}),
    )
    .unwrap();
    ProtocolProvider::new("opaque-service", LlmProtocol::Chat, &config, "same-model").unwrap()
}

#[tokio::test]
async fn custom_chat_stream_preserves_the_same_structured_reasoning_as_nonstream() {
    for (detail, flattenable) in [
        (
            json!({"type":"reasoning.text","text":"thought","id":"rs-1","index":0}),
            true,
        ),
        (
            json!({"type":"reasoning.text","text":"thought","signature":"","id":"rs-1","index":0}),
            true,
        ),
        (
            json!({"type":"reasoning.text","text":"thought","signature":"signature-evidence","id":"rs-1","index":0}),
            false,
        ),
        (
            json!({"type":"reasoning.encrypted","data":"opaque-evidence","id":"rs-1","index":0}),
            false,
        ),
    ] {
        let message = json!({"content":"OK","reasoning":"duplicate-alias","reasoning_details":[detail.clone()]});
        let nonstream =
            json!({"model":"same-model","choices":[{"message":message,"finish_reason":"stop"}]})
                .to_string();
        let sse = format!(
            "data: {}\n\ndata: [DONE]\n\n",
            json!({"choices":[{"delta":message,"finish_reason":"stop"}]})
        );
        let (url, server) = capture(vec![
            ("application/json", nonstream),
            ("text/event-stream", sse),
        ])
        .await;
        let connection = chat_connection(&url, ReasoningReplay::ProtocolDefault);
        let nonstream = connection
            .chat(ChatRequest::new_user("hello", "same-model"))
            .await
            .unwrap();
        let streamed = stream_reasoning_output(&connection).await;
        assert_eq!(streamed, nonstream.reasoning);
        assert!(!streamed.display_text().contains("duplicate-alias"));
        let continuation = streamed.continuation.unwrap();
        let ReasoningContinuation::Blocks(blocks) = &continuation else {
            panic!("structured input must remain structured");
        };
        match &blocks[0] {
            ReasoningBlock::Text(block) => {
                assert_eq!(block.text, "thought");
                assert_eq!(
                    block.signature,
                    detail
                        .get("signature")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                );
                assert_eq!(block.provider_item_id.as_deref(), Some("rs-1"));
                assert_eq!(block.provider_index, Some(0));
            }
            ReasoningBlock::Encrypted(block) => {
                assert_eq!(block.data, "opaque-evidence");
                assert_eq!(block.provider_item_id.as_deref(), Some("rs-1"));
            }
            ReasoningBlock::Summary(_) => panic!("unexpected summary"),
        }
        let request = tool_history(continuation);
        for replay in [
            ReasoningReplay::ProtocolDefault,
            ReasoningReplay::Reasoning,
            ReasoningReplay::ReasoningContent,
            ReasoningReplay::Omit,
        ] {
            let result = provider(LlmProtocol::Chat, replay).body(request.clone(), false);
            if replay == ReasoningReplay::Omit {
                let (_, body) = result.unwrap();
                assert!(body["messages"][1].get("reasoning").is_none());
                assert!(body["messages"][1].get("reasoning_content").is_none());
                assert_eq!(body["messages"][1]["tool_calls"][0]["id"], "call-1");
                assert_eq!(body["messages"][2]["tool_call_id"], "call-1");
            } else if flattenable {
                assert!(result.is_ok());
            } else {
                let error = result.unwrap_err();
                assert_eq!(error.error_code(), ErrorCode::InvalidRequest);
                assert!(!error.to_string().contains("signature-evidence"));
                assert!(!error.to_string().contains("opaque-evidence"));
            }
        }
        assert_eq!(server.finish().await.len(), 2);
    }
}

#[tokio::test]
async fn custom_chat_auto_keeps_plain_alias_fallback_and_plain_structured_boundaries() {
    for alias in ["reasoning", "reasoning_content", "thinking"] {
        let mut delta = json!({"reasoning_details":[]});
        delta[alias] = json!("plain thought");
        let sse = format!(
            "data: {}\n\ndata: [DONE]\n\n",
            json!({"choices":[{"delta":delta,"finish_reason":"stop"}]})
        );
        let (url, server) = capture(vec![("text/event-stream", sse)]).await;
        let connection = chat_connection(&url, ReasoningReplay::ProtocolDefault);
        let continuation = stream_reasoning_output(&connection).await.continuation;
        assert_eq!(
            continuation,
            Some(ReasoningContinuation::Text("plain thought".into()))
        );
        server.finish().await;
    }
    let deltas = [
        json!({"reasoning_content":"prelude"}),
        json!({"reasoning_details":[{"type":"reasoning.encrypted","data":"opaque","id":"rs-1","index":0}]}),
        json!({"thinking":"suffix"}),
    ];
    let mut sse = deltas
        .iter()
        .map(|delta| format!("data: {}\n\n", json!({"choices":[{"delta":delta}]})))
        .collect::<String>();
    sse.push_str("data: [DONE]\n\n");
    let (url, server) = capture(vec![("text/event-stream", sse)]).await;
    let connection = chat_connection(&url, ReasoningReplay::ProtocolDefault);
    let reasoning = stream_reasoning_output(&connection).await;
    assert_eq!(reasoning.display_text(), "preludesuffix");
    let Some(ReasoningContinuation::Blocks(blocks)) = reasoning.continuation else {
        panic!("mixed input must preserve structured continuation");
    };
    assert_eq!(blocks.len(), 3);
    assert!(matches!(&blocks[0],ReasoningBlock::Text(block) if block.text=="prelude"));
    assert!(matches!(&blocks[1],ReasoningBlock::Encrypted(block) if block.data=="opaque"));
    assert!(matches!(&blocks[2],ReasoningBlock::Text(block) if block.text=="suffix"));
    server.finish().await;
}

#[test]
fn declared_efforts_preserve_independent_thinking_switch() {
    let mut provider = provider(LlmProtocol::Chat, ReasoningReplay::ProtocolDefault);
    provider
        .models
        .get_mut("same-model")
        .unwrap()
        .reasoning_efforts = Some(vec![
        ReasoningEffort::Light,
        ReasoningEffort::Medium,
        ReasoningEffort::XHigh,
    ]);
    for enabled in [false, true] {
        let mut request = ChatRequest::new_user("hello", "same-model");
        request.reasoning_effort = Some(ReasoningEffort::XHigh);
        request.request_parameters = serde_json::from_value(
            json!({"chat_template_kwargs":{"enable_thinking":enabled,"sibling":7}}),
        )
        .unwrap();
        let (_, body) = provider.body(request, false).unwrap();
        assert_eq!(body["reasoning_effort"], "xhigh");
        assert_eq!(
            body["chat_template_kwargs"],
            json!({"enable_thinking":enabled,"sibling":7})
        );
    }
}

#[tokio::test]
async fn shared_mock_server_drives_all_three_protocols_json_and_streaming_tool_loops() {
    use crate::test_support::{
        collect_first_model_error, collect_model_events, collect_tool_arguments,
    };
    use std::time::Duration;
    use talos_llm_mock::{MockScript, ScriptResponse};

    for protocol in [
        LlmProtocol::Chat,
        LlmProtocol::Responses,
        LlmProtocol::Messages,
    ] {
        let script: MockScript = serde_json::from_value(json!({
            "steps": [
                {
                    "expect": { "model": "same-model", "user_contains": "run tool" },
                    "response": {
                        "tool": { "id": "call_1", "name": "Bash", "arguments": { "command": "echo ok" } }
                    }
                },
                {
                    "expect": {
                        "model": "same-model",
                        "tool_call_id": "call_1",
                        "tool_result_contains": "ok"
                    },
                    "response": { "text": "final answer" }
                },
                {
                    "expect": { "model": "same-model", "user_contains": "plain" },
                    "response": { "text": "json reply" }
                },
                {
                    "expect": { "model": "same-model", "user_contains": "json tool" },
                    "response": {
                        "tool": { "id": "call_2", "name": "Bash", "arguments": { "command": "pwd" } }
                    }
                },
                {
                    "expect": { "model": "same-model", "user_contains": "hold" },
                    "response": { "text": "partial", "wait_for_disconnect": true }
                },
                {
                    "expect": { "model": "same-model", "user_contains": "cut" },
                    "response": { "text": "cut", "truncate": true }
                }
            ]
        }))
        .unwrap();

        let server = MockHttpServer::start_script(script).await.unwrap();
        let config: ProviderConfig = serde_json::from_value(json!({
            "base_url": server.url_with_path("/v1"),
            "api_key": "dummy-key",
            "models": [{"id": "same-model"}]
        }))
        .unwrap();
        let provider = ProtocolProvider::new("mock-conn", protocol, &config, "same-model").unwrap();

        // Step 1 (streaming): tool call with arguments and positive usage.
        let events_1 = collect_model_events(
            provider
                .stream_model_blocks(ChatRequest::new_user("run tool", "same-model"))
                .await
                .unwrap(),
        )
        .await;
        let has_tool = events_1.iter().any(|ev| {
            matches!(
                ev,
                ModelBlockStreamEvent::BlockStarted(started)
                    if started.tool_call.as_ref().and_then(|c| c.call_id.as_deref()) == Some("call_1")
                        && started.tool_call.as_ref().and_then(|c| c.tool_name.as_deref()) == Some("Bash")
            )
        });
        assert!(has_tool, "{protocol:?} missing tool start: {events_1:?}");
        assert_eq!(
            collect_tool_arguments(&events_1, None),
            r#"{"command":"echo ok"}"#,
            "{protocol:?}"
        );
        let usage_1 = events_1.iter().find_map(|ev| match ev {
            ModelBlockStreamEvent::Done { usage, .. } => usage.clone(),
            _ => None,
        });
        assert!(
            usage_1.as_ref().is_some_and(|u| u.total_tokens > 0),
            "{protocol:?} missing positive stream tool usage: {events_1:?}"
        );

        // Step 2 (streaming): follow-up with tool result returns text and positive usage.
        let followup = ChatRequest::builder()
            .model("same-model")
            .messages(vec![
                ChatMessage::user("run tool"),
                ChatMessage::assistant_with_tool_calls(
                    "",
                    vec![FunctionCall::new(
                        "call_1",
                        "Bash",
                        json!({"command": "echo ok"}),
                    )],
                ),
                ChatMessage::tool("call_1", "Bash", "ok"),
            ])
            .build();
        let events_2 =
            collect_model_events(provider.stream_model_blocks(followup).await.unwrap()).await;
        let text_2: String = events_2
            .iter()
            .filter_map(|ev| match ev {
                ModelBlockStreamEvent::BlockDelta {
                    delta: ModelBlockDelta::AssistantText { delta },
                    ..
                } => Some(delta.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(text_2, "final answer", "{protocol:?}");
        let usage_2 = events_2.iter().find_map(|ev| match ev {
            ModelBlockStreamEvent::Done { usage, .. } => usage.clone(),
            _ => None,
        });
        assert!(
            usage_2.as_ref().is_some_and(|u| u.total_tokens > 0),
            "{protocol:?} missing positive stream text usage: {events_2:?}"
        );

        // Step 3 (non-streaming JSON): plain text with positive usage.
        let json_reply = provider
            .chat(ChatRequest::new_user("plain", "same-model"))
            .await
            .unwrap();
        assert_eq!(json_reply.content, "json reply", "{protocol:?}");
        assert!(
            json_reply.usage.total_tokens > 0,
            "{protocol:?} missing positive JSON usage"
        );

        // Step 4 (non-streaming JSON): tool call with positive usage.
        let json_tool = provider
            .chat(ChatRequest::new_user("json tool", "same-model"))
            .await
            .unwrap();
        let calls = json_tool.tool_calls.expect("non-streaming tool call");
        assert_eq!(calls.len(), 1, "{protocol:?}");
        assert_eq!(calls[0].id, "call_2", "{protocol:?}");
        assert_eq!(calls[0].name, "Bash", "{protocol:?}");
        assert_eq!(
            calls[0].arguments,
            json!({"command": "pwd"}),
            "{protocol:?}"
        );
        assert!(json_tool.usage.total_tokens > 0, "{protocol:?}");

        // Step 5 (held stream): delivers delta and never emits Done before cancellation.
        let mut held = provider
            .stream_model_blocks(ChatRequest::new_user("hold", "same-model"))
            .await
            .unwrap();
        let mut saw_delta = false;
        while let Ok(Some(item)) =
            tokio::time::timeout(Duration::from_millis(80), held.next()).await
        {
            let ev = item.expect("held delta should succeed");
            assert!(
                !matches!(ev, ModelBlockStreamEvent::Done { .. }),
                "{protocol:?} held stream must not emit Done"
            );
            if matches!(
                ev,
                ModelBlockStreamEvent::BlockDelta {
                    delta: ModelBlockDelta::AssistantText { .. },
                    ..
                }
            ) {
                saw_delta = true;
            }
        }
        assert!(saw_delta, "{protocol:?} held stream should emit delta");
        drop(held);

        // Step 6 (truncated stream): fails with error instead of clean Done.
        let err = collect_first_model_error(
            provider
                .stream_model_blocks(ChatRequest::new_user("cut", "same-model"))
                .await
                .unwrap(),
        )
        .await;
        assert!(!err.to_string().is_empty(), "{protocol:?}");

        server
            .shutdown()
            .await
            .expect("scripted protocol steps should verify");

        // Dynamic handler smoke check with real ProtocolProvider.
        let dynamic = MockHttpServer::start_with_handler(|path, body| {
            let reply: ScriptResponse =
                serde_json::from_value(json!({ "text": "dynamic ok" })).unwrap();
            reply.to_mock_response(path, body)
        })
        .await;
        let dyn_config: ProviderConfig = serde_json::from_value(json!({
            "base_url": dynamic.url_with_path("/v1"),
            "api_key": "dummy-key",
            "models": [{"id": "same-model"}]
        }))
        .unwrap();
        let dyn_provider =
            ProtocolProvider::new("mock-dyn", protocol, &dyn_config, "same-model").unwrap();
        let dyn_resp = dyn_provider
            .chat(ChatRequest::new_user("hi", "same-model"))
            .await
            .unwrap();
        assert_eq!(dyn_resp.content, "dynamic ok", "{protocol:?}");
        assert!(dyn_resp.usage.total_tokens > 0, "{protocol:?}");
    }
}
