use super::*;
use std::future::Future;
use std::pin::Pin;
use talos_memory::{MemoryReader, MemoryScope};
use talos_types::{
    MemoryGetRequest, MemoryGetResponse, MemoryImportance, MemoryInfo, MemoryKind, MemorySearchHit,
    MemorySearchRequest, MemorySearchResponse, MemorySourceInfo,
};

const MEMORY_BODY: &str = "The user prefers concise architecture proposals.";

struct TestMemoryReader;

impl MemoryReader for TestMemoryReader {
    fn search<'a>(
        &'a self,
        _scope: &'a MemoryScope,
        _request: MemorySearchRequest,
    ) -> Pin<Box<dyn Future<Output = TalosResult<MemorySearchResponse>> + Send + 'a>> {
        Box::pin(async {
            Ok(MemorySearchResponse {
                data: vec![MemorySearchHit {
                    memory_id: "mem-1".to_string(),
                    title: "Architecture preference".to_string(),
                    preview: "Concise architecture".to_string(),
                    kind: MemoryKind::Preference,
                    importance: MemoryImportance::High,
                    occurred_at: 1,
                    rank: 1,
                    source: memory_source(),
                }],
            })
        })
    }

    fn get<'a>(
        &'a self,
        _scope: &'a MemoryScope,
        _request: MemoryGetRequest,
    ) -> Pin<Box<dyn Future<Output = TalosResult<MemoryGetResponse>> + Send + 'a>> {
        Box::pin(async {
            Ok(MemoryGetResponse {
                memory: MemoryInfo {
                    memory_id: "mem-1".to_string(),
                    title: "Architecture preference".to_string(),
                    body: MEMORY_BODY.to_string(),
                    kind: MemoryKind::Preference,
                    importance: MemoryImportance::High,
                    occurred_at: 1,
                    source: memory_source(),
                },
            })
        })
    }
}

fn memory_tool_loop_provider() -> ScriptedProvider {
    ScriptedProvider::new("memory-tool-loop", |round, request| {
        let tool_call = match round {
            0 => Some(FunctionCall::new(
                "search-memory",
                "MemorySearch",
                json!({ "query": "architecture" }),
            )),
            1 => {
                let search_result = request
                    .messages
                    .iter()
                    .find(|message| message.tool_call_id.as_deref() == Some("search-memory"))
                    .expect("search result should reach the next model round");
                assert!(search_result.content.contains("mem-1"));
                assert!(search_result.content.contains("Concise architecture"));
                assert!(!request
                    .messages
                    .iter()
                    .any(|message| message.content.contains("Retrieved memories:")));
                Some(FunctionCall::new(
                    "get-memory",
                    "MemoryGet",
                    json!({ "memoryId": "mem-1" }),
                ))
            }
            2 => {
                let get_result = request
                    .messages
                    .iter()
                    .find(|message| message.tool_call_id.as_deref() == Some("get-memory"))
                    .expect("get result should reach the next model round");
                assert!(get_result.content.contains(MEMORY_BODY));
                assert_eq!(
                    request
                        .messages
                        .iter()
                        .filter(|message| message.content.contains(MEMORY_BODY))
                        .count(),
                    1
                );
                None
            }
            other => panic!("unexpected memory model round {other}"),
        };
        Ok(ChatResponse {
            content: if tool_call.is_some() {
                String::new()
            } else {
                "Memory used once.".to_string()
            },
            reasoning: ReasoningOutput::default(),
            model: request.model,
            usage: Usage::default(),
            finish_reason: Some(if tool_call.is_some() {
                "tool_calls".to_string()
            } else {
                "stop".to_string()
            }),
            tool_calls: tool_call.map(|call| vec![call]),
        })
    })
}

#[tokio::test]
async fn search_then_get_injects_only_the_complete_memory() {
    let provider = Arc::new(memory_tool_loop_provider());
    let tool_registry = Arc::new(ToolRegistry::new());
    register_core_local_tools(tool_registry.as_ref());
    tool_registry.set_memory_reader(Arc::new(TestMemoryReader));
    let workspace_dir = test_workspace_dir();
    let memory_store = Arc::new(TestMemoryStore::new());
    let mut config = workspace_kernel_config(&workspace_dir);
    config.prompt.bootstrap.enabled = false;
    let mut ctx = build_ctx_with_stream_for_session("memory-tool-loop", None);

    let result = run_general_turn(
        &mut ctx,
        "talos",
        "assistant",
        "Use long-term memory for my architecture preference.",
        provider.clone(),
        tool_registry.clone(),
        tool_registry,
        memory_store,
        &config,
        skill_options_from_config(&workspace_dir, &config),
    )
    .await
    .expect("memory tool loop should succeed");

    assert_eq!(result.output_text(), "Memory used once.");
    assert_eq!(provider.round.load(Ordering::SeqCst), 3);
}

fn memory_source() -> MemorySourceInfo {
    MemorySourceInfo {
        project_id: None,
        expires_at: None,
        date: "2026-07-17".to_string(),
        session_id: Some("session-1".to_string()),
        from_seq: Some(1),
        until_seq: Some(2),
    }
}

#[test]
fn untrimmed_round_filters_expired_memory_results_without_changing_history() {
    let prepared = prepared_general_turn(
        "s1",
        "i1",
        vec![ChatMessage::user("My own reference to expired body")],
        "s1",
        None,
    );
    let mut state = GeneralTurnLoopState::new(Box::default());
    let expired = MemorySourceInfo {
        expires_at: Some(2),
        ..memory_source()
    };
    let memory = MemoryInfo {
        memory_id: "old".into(),
        title: "expired title".into(),
        body: "expired body".into(),
        kind: MemoryKind::Fact,
        importance: MemoryImportance::Normal,
        occurred_at: 1,
        source: expired.clone(),
    };
    let hit = |rank, preview: &str, source| MemorySearchHit {
        memory_id: format!("hit-{rank}"),
        title: format!("title-{rank}"),
        preview: preview.into(),
        kind: MemoryKind::Fact,
        importance: MemoryImportance::Normal,
        occurred_at: 1,
        rank,
        source,
    };
    let search = MemorySearchResponse {
        data: vec![
            hit(1, "expired preview", expired),
            hit(
                2,
                "live preview",
                MemorySourceInfo {
                    expires_at: Some(i64::MAX),
                    ..memory_source()
                },
            ),
            hit(3, "permanent preview", memory_source()),
        ],
    };
    let output = |id: &str, name: &str, value| crate::ToolExecutionOutput {
        action_id: None,
        metrics: None,
        call_id: id.into(),
        tool_name: name.into(),
        arguments: json!({}),
        outcome: ToolDispatchOutcome::executed(ToolOutputPayload::success_structured(value)),
        is_error: false,
    };
    let results = super::super::tool_batch::collect_general_turn_tool_batch(vec![
        output("get", "MemoryGet", json!(MemoryGetResponse { memory })),
        output("search", "memory_search", json!(search)),
    ])
    .unwrap();
    state.context.entries.push(
        ChatMessage::assistant_with_tool_calls(
            "",
            vec![
                FunctionCall::new("get", "MemoryGet", json!({"memoryId":"old"})),
                FunctionCall::new("search", "memory_search", json!({"query":"example"})),
            ],
        )
        .into(),
    );
    state
        .context
        .entries
        .extend(results.tool_messages.into_iter().map(Entry::from));
    let request = build_general_turn_step_request(&prepared, &state, Vec::new(), false, 4, 2000);
    assert_eq!(request.messages.len(), 4);
    assert_eq!(
        request.messages[0].content,
        "My own reference to expired body"
    );
    assert_eq!(request.messages[2].tool_call_id.as_deref(), Some("get"));
    assert_eq!(request.messages[3].tool_call_id.as_deref(), Some("search"));
    assert!(request.messages[2].content.contains("memory has expired"));
    assert!(request.messages[3].content.contains("live preview"));
    assert!(request.messages[3].content.contains("permanent preview"));
    for message in &request.messages[2..] {
        assert_eq!(message.role, talos_llm_provider::Role::Tool);
        for hidden in ["expired body", "expired title", "expired preview"] {
            assert!(!message.content.contains(hidden));
        }
    }
    assert!(state
        .context
        .messages()
        .nth(1)
        .unwrap()
        .content
        .contains("expired body"));
    assert!(state
        .context
        .messages()
        .nth(2)
        .unwrap()
        .content
        .contains("expired preview"));
}
