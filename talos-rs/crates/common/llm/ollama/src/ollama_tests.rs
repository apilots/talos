use super::*;
use talos_llm_provider::test_support::spawn_captured_response;
use talos_llm_provider::{
    ChatMessage, FunctionCall, LlmProvider, ReasoningContinuation, ReasoningEffort,
};

#[test]
fn chat_maps_reasoning_effort_for_ollama() {
    for (effort, expected) in [
        (ReasoningEffort::Light, "low"),
        (ReasoningEffort::Medium, "medium"),
        (ReasoningEffort::High, "high"),
        (ReasoningEffort::XHigh, "high"),
    ] {
        let request = ChatRequest::builder()
            .model("gpt-oss:20b")
            .message("hello")
            .reasoning_effort(Some(effort))
            .build();
        let actual =
            serde_json::to_value(OllamaProvider::build_request(request, false).unwrap()).unwrap();
        assert_eq!(actual["reasoning_effort"], expected);
    }

    let request = ChatRequest::builder()
        .model("gpt-oss:20b")
        .message("hello")
        .build();
    let actual =
        serde_json::to_value(OllamaProvider::build_request(request, false).unwrap()).unwrap();
    assert!(actual.get("reasoning_effort").is_none());
}

#[test]
fn chat_replays_reasoning_before_tool_calls() {
    let request = ChatRequest::builder()
        .model("gpt-oss:20b")
        .messages(vec![ChatMessage::assistant_with_tool_calls(
            "",
            vec![FunctionCall::new("call-1", "read", serde_json::json!({}))],
        )
        .with_reasoning_continuation(ReasoningContinuation::Text(
            "reasoning".to_string(),
        ))])
        .build();

    let request =
        OllamaProvider::build_request(request, false).expect("Ollama chat request should build");
    let actual = serde_json::to_value(request).expect("chat request should serialize");

    assert_eq!(actual["messages"][0]["reasoning"], "reasoning");
    assert_eq!(actual["messages"][0]["tool_calls"][0]["id"], "call-1");
}

#[tokio::test]
async fn chat_uses_ollama_v1_endpoint_and_identity() {
    let body = serde_json::json!({
        "model": "qwen3",
        "choices": [{"message": {"content": "ok"}, "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2}
    })
    .to_string();
    let (base_url, captured) =
        spawn_captured_response("200 OK", "application/json", vec![body]).await;

    let provider = OllamaProvider::new(OllamaConfig::new(base_url, "qwen3"));
    let response = provider
        .chat(ChatRequest::new_user("hello", "qwen3"))
        .await
        .expect("chat should succeed");

    assert_eq!(provider.name(), "ollama");
    assert_eq!(provider.default_model(), "qwen3");
    let (headers, _) = captured.await.expect("path should be captured");
    assert_eq!(
        headers
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .unwrap_or_default(),
        "/v1/chat/completions"
    );
    assert_eq!(response.content, "ok");
}

#[test]
fn maximum_effort_is_not_silently_reduced_to_high() {
    let mut request = ChatRequest::new_user("hello", "gpt-oss:20b");
    request.reasoning_effort = Some(ReasoningEffort::Max);
    assert!(OllamaProvider::build_request(request, false)
        .unwrap_err()
        .is_code(talos_error::ErrorCode::InvalidRequest));
}
