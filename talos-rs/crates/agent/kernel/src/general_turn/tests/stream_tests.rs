use super::*;
use talos_llm_provider::{
    ModelBlockCompleted, ModelBlockDelta, ModelBlockKind, ModelBlockStarted, ModelBlockStream,
    ModelBlockStreamEvent, ModelOutputPhase,
};

#[path = "stream_phase_tests.rs"]
mod phase_tests;
#[path = "stream_recovery_tests.rs"]
mod recovery_tests;
#[path = "stream_steering_tests.rs"]
mod steering_tests;

pub(super) struct ScriptedModelBlockProvider {
    name: &'static str,
    rounds: Vec<Vec<ModelBlockStreamEvent>>,
    requests: std::sync::Mutex<Vec<ChatRequest>>,
}

impl ScriptedModelBlockProvider {
    pub(super) fn new(name: &'static str, events: Vec<ModelBlockStreamEvent>) -> Self {
        Self::with_rounds(name, vec![events])
    }

    fn with_rounds(name: &'static str, rounds: Vec<Vec<ModelBlockStreamEvent>>) -> Self {
        assert!(!rounds.is_empty());
        Self {
            name,
            rounds,
            requests: Default::default(),
        }
    }
}

#[async_trait]
impl LlmProvider for ScriptedModelBlockProvider {
    fn name(&self) -> &str {
        self.name
    }

    async fn chat(&self, _request: ChatRequest) -> TalosResult<ChatResponse> {
        panic!("chat should not be called in scripted model block tests");
    }

    async fn stream(&self, _request: ChatRequest) -> TalosResult<ChatStream> {
        let (_tx, rx) = mpsc::channel::<TalosResult<ChatChunk>>(1);
        Ok(ChatStream::new(rx))
    }

    async fn stream_model_blocks(&self, request: ChatRequest) -> TalosResult<ModelBlockStream> {
        let (tx, rx) = mpsc::channel::<TalosResult<ModelBlockStreamEvent>>(16);
        let mut requests = self.requests.lock().unwrap();
        let call = requests.len();
        requests.push(request);
        let events = self.rounds[call.min(self.rounds.len() - 1)].clone();
        tokio::spawn(async move {
            for event in events {
                tx.send(Ok(event))
                    .await
                    .expect("scripted event should send");
            }
        });
        Ok(ModelBlockStream::new(rx))
    }

    fn default_model(&self) -> String {
        self.name.to_string()
    }
}

fn assistant_started(model_item_id: &str, output_phase: ModelOutputPhase) -> ModelBlockStreamEvent {
    ModelBlockStreamEvent::BlockStarted(ModelBlockStarted {
        model_item_id: model_item_id.to_string(),
        provider_item_id: None,
        kind: ModelBlockKind::AssistantText,
        output_phase,
        tool_call: None,
    })
}

fn reasoning_started(model_item_id: &str) -> ModelBlockStreamEvent {
    ModelBlockStreamEvent::BlockStarted(ModelBlockStarted {
        model_item_id: model_item_id.to_string(),
        provider_item_id: None,
        kind: ModelBlockKind::Reasoning,
        output_phase: ModelOutputPhase::Unknown,
        tool_call: None,
    })
}

fn block_completed(model_item_id: &str) -> ModelBlockStreamEvent {
    ModelBlockStreamEvent::BlockCompleted(ModelBlockCompleted {
        model_item_id: model_item_id.to_string(),
    })
}

fn tool_started(index: usize, call_id: &str, tool_name: Option<&str>) -> ModelBlockStreamEvent {
    ModelBlockStreamEvent::BlockStarted(ModelBlockStarted::tool_call(
        index,
        Some(call_id.to_string()),
        tool_name.map(str::to_string),
    ))
}

fn tool_calls_done() -> ModelBlockStreamEvent {
    ModelBlockStreamEvent::Done {
        finish_reason: Some("tool_calls".into()),
        usage: None,
    }
}

pub(super) fn read_tool_provider(path: &str) -> ScriptedModelBlockProvider {
    ScriptedModelBlockProvider::new(
        "streaming-tool-execution",
        vec![
            assistant_started("assistant_text", ModelOutputPhase::Unknown),
            assistant_delta("assistant_text", "Inspecting a file."),
            block_completed("assistant_text"),
            tool_started(0, "call_read", Some("read")),
            tool_args_delta("tool_call_0", &json!({"path": path}).to_string()),
            block_completed("tool_call_0"),
            tool_calls_done(),
        ],
    )
}

fn reasoning_completed(text: &str) -> ModelBlockStreamEvent {
    ModelBlockStreamEvent::ReasoningCompleted {
        output: ReasoningOutput {
            display_text: vec![text.to_string()],
            continuation: Some(ReasoningContinuation::Text(text.to_string())),
        },
    }
}

fn done() -> ModelBlockStreamEvent {
    ModelBlockStreamEvent::Done {
        finish_reason: Some("stop".to_string()),
        usage: None,
    }
}

pub(super) fn answer_events(
    text: &str,
    phase: ModelOutputPhase,
    provider_item_id: Option<&str>,
) -> Vec<ModelBlockStreamEvent> {
    vec![
        ModelBlockStreamEvent::BlockStarted(ModelBlockStarted::assistant_text(
            provider_item_id.map(str::to_owned),
            phase,
        )),
        assistant_delta("assistant_text", text),
        block_completed("assistant_text"),
        done(),
    ]
}

#[tokio::test]
async fn assistant_delta_without_block_fails() {
    let provider = Arc::new(ScriptedModelBlockProvider::new(
        "assistant-delta-without-block",
        vec![ModelBlockStreamEvent::BlockDelta {
            model_item_id: "missing-assistant".to_string(),
            delta: ModelBlockDelta::AssistantText {
                delta: "orphan".to_string(),
            },
        }],
    ));

    let err = stream_round(
        provider,
        ChatRequest::new_user("test", "test-model"),
        0,
        KernelModelCallMode::WorkingLoop,
        None,
        None,
        None,
        None,
    )
    .await
    .expect_err("orphan assistant delta should fail");

    assert!(err
        .to_string()
        .contains("assistant text delta received without active assistant block"));
}

fn assistant_delta(model_item_id: &str, delta: &str) -> ModelBlockStreamEvent {
    ModelBlockStreamEvent::BlockDelta {
        model_item_id: model_item_id.to_string(),
        delta: ModelBlockDelta::AssistantText {
            delta: delta.to_string(),
        },
    }
}

fn reasoning_delta(model_item_id: &str, delta: &str) -> ModelBlockStreamEvent {
    ModelBlockStreamEvent::BlockDelta {
        model_item_id: model_item_id.to_string(),
        delta: ModelBlockDelta::ReasoningText {
            delta: delta.to_string(),
        },
    }
}

fn tool_args_delta(model_item_id: &str, delta: &str) -> ModelBlockStreamEvent {
    ModelBlockStreamEvent::BlockDelta {
        model_item_id: model_item_id.to_string(),
        delta: ModelBlockDelta::ToolArguments {
            delta: delta.to_string(),
        },
    }
}

fn tool_progress_delta(model_item_id: &str, delta: &str) -> ModelBlockStreamEvent {
    ModelBlockStreamEvent::BlockDelta {
        model_item_id: model_item_id.to_string(),
        delta: ModelBlockDelta::ToolProgress {
            delta: delta.to_string(),
        },
    }
}

#[tokio::test]
async fn stream_round_rejects_invalid_model_block_sequences() {
    struct InvalidStreamCase {
        name: &'static str,
        summary: Option<&'static str>,
        events: Vec<ModelBlockStreamEvent>,
        expected_error: &'static str,
    }

    for case in [
        InvalidStreamCase {
            name: "reasoning-delta-without-block",
            summary: None,
            events: vec![reasoning_delta("missing-reasoning", "think")],
            expected_error: "reasoning delta received without active reasoning block",
        },
        InvalidStreamCase {
            name: "tool-args-without-block",
            summary: None,
            events: vec![tool_args_delta("missing-tool", "{}")],
            expected_error: "tool arguments delta received without active tool block",
        },
        InvalidStreamCase {
            name: "tool-call-without-name",
            summary: None,
            events: vec![
                tool_started(0, "call-1", None),
                block_completed("tool_call_0"),
                done(),
            ],
            expected_error: "tool call 0:0 completed without a tool name",
        },
        InvalidStreamCase {
            name: "assistant-wrong-id",
            summary: None,
            events: vec![
                assistant_started("assistant-1", ModelOutputPhase::Unknown),
                assistant_delta("assistant-2", "wrong"),
            ],
            expected_error:
                "assistant text delta received without active assistant block assistant-2",
        },
        InvalidStreamCase {
            name: "final-then-tool",
            summary: Some("Summary"),
            events: vec![
                assistant_started("final", ModelOutputPhase::FinalAnswer),
                assistant_delta("final", "Final"),
                block_completed("final"),
                tool_started(0, "call_after_final", Some("read")),
            ],
            expected_error: "tool call block received after final answer started",
        },
        InvalidStreamCase {
            name: "final-then-commentary",
            summary: Some("Summary"),
            events: vec![
                assistant_started("final", ModelOutputPhase::FinalAnswer),
                assistant_delta("final", "Final"),
                block_completed("final"),
                assistant_started("commentary", ModelOutputPhase::Unknown),
            ],
            expected_error: "unknown assistant text received after final answer started",
        },
        InvalidStreamCase {
            name: "final-then-tool-args",
            summary: Some("Summary"),
            events: vec![
                assistant_started("final", ModelOutputPhase::FinalAnswer),
                assistant_delta("final", "Final"),
                block_completed("final"),
                tool_args_delta("tool_call_0", "{}"),
            ],
            expected_error: "tool arguments delta received after final answer started",
        },
        InvalidStreamCase {
            name: "final-then-reasoning",
            summary: Some("Summary"),
            events: vec![
                assistant_started("final", ModelOutputPhase::FinalAnswer),
                assistant_delta("final", "Final"),
                block_completed("final"),
                reasoning_started("late-reasoning"),
            ],
            expected_error: "reasoning block received after final answer started",
        },
        InvalidStreamCase {
            name: "unknown-completion",
            summary: None,
            events: vec![block_completed("missing-block"), done()],
            expected_error: "model block completed without active block missing-block",
        },
        InvalidStreamCase {
            name: "pending-tool-then-final",
            summary: Some("Summary"),
            events: vec![
                tool_started(0, "call_pending", Some("read")),
                tool_args_delta("tool_call_0", "{\"path\":\"/tmp/a\"}"),
                assistant_started("final", ModelOutputPhase::FinalAnswer),
            ],
            expected_error: "final answer started after tool call was emitted in same round",
        },
        InvalidStreamCase {
            name: "tool-progress-without-block",
            summary: None,
            events: vec![tool_progress_delta("missing-tool", "orphan progress")],
            expected_error: "tool progress delta received without active tool block",
        },
    ] {
        let provider = Arc::new(ScriptedModelBlockProvider::new(case.name, case.events));
        let Err(err) = stream_round(
            provider,
            ChatRequest::new_user("test", "test-model"),
            0,
            KernelModelCallMode::WorkingLoop,
            case.summary.map(str::to_string),
            None,
            None,
            None,
        )
        .await
        else {
            panic!("case = {}: expected failure", case.name);
        };
        assert!(
            err.to_string().contains(case.expected_error),
            "case = {}: unexpected error {err}",
            case.name
        );
    }
}

#[tokio::test]
async fn multiple_assistant_blocks_keep_separate_lifecycle() {
    let provider = Arc::new(ScriptedModelBlockProvider::new(
        "multiple-assistant-blocks",
        vec![
            assistant_started("assistant-1", ModelOutputPhase::Unknown),
            assistant_delta("assistant-1", "first "),
            block_completed("assistant-1"),
            assistant_started("assistant-2", ModelOutputPhase::Unknown),
            assistant_delta("assistant-2", "second"),
            block_completed("assistant-2"),
            done(),
        ],
    ));

    let result = stream_round(
        provider,
        ChatRequest::new_user("test", "test-model"),
        0,
        KernelModelCallMode::WorkingLoop,
        None,
        None,
        None,
        None,
    )
    .await
    .expect("multiple assistant blocks should stream");

    assert_eq!(result.content, "first second");
}

#[tokio::test]
async fn explicit_final_closes_active_non_final_blocks_before_summary() {
    for (name, events) in [
        (
            "reasoning-then-final",
            vec![
                reasoning_started("reasoning-1"),
                reasoning_delta("reasoning-1", "thinking"),
                assistant_started("final", ModelOutputPhase::FinalAnswer),
                assistant_delta("final", "Final answer."),
                block_completed("final"),
                reasoning_completed("thinking"),
                done(),
            ],
        ),
        (
            "commentary-then-final",
            vec![
                assistant_started("commentary", ModelOutputPhase::Unknown),
                assistant_delta("commentary", "Working note."),
                assistant_started("final", ModelOutputPhase::FinalAnswer),
                assistant_delta("final", "Final answer."),
                block_completed("final"),
                done(),
            ],
        ),
    ] {
        let provider = Arc::new(ScriptedModelBlockProvider::new(name, events));
        let (tx, mut rx) = mpsc::channel(16);

        stream_round(
            provider,
            ChatRequest::new_user("test", "test-model"),
            0,
            KernelModelCallMode::WorkingLoop,
            Some("Summary".to_string()),
            Some(&tx),
            None,
            None,
        )
        .await
        .unwrap_or_else(|e| panic!("case = {name}: explicit final should stream: {e}"));

        let mut payloads = Vec::new();
        while let Ok(event) = rx.try_recv() {
            payloads.push(event.payload);
        }
        let final_started = payloads
            .iter()
            .rposition(|payload| {
                matches!(payload, AgentKernelEventPayload::AssistantTextStarted(_))
            })
            .unwrap_or_else(|| panic!("case = {name}: final should start"));

        assert!(
            payloads[..final_started]
                .iter()
                .all(|payload| !matches!(payload, AgentKernelEventPayload::ExecutionSummary(_))),
            "case = {name}: summary emitted before final block"
        );
    }
}

#[tokio::test]
async fn repeated_completion_for_known_closed_reasoning_is_ignored() {
    let provider = Arc::new(ScriptedModelBlockProvider::new(
        "repeated-known-completion",
        vec![
            reasoning_started("reasoning-1"),
            reasoning_delta("reasoning-1", "thinking live"),
            assistant_started("final", ModelOutputPhase::FinalAnswer),
            block_completed("reasoning-1"),
            assistant_delta("final", "Final answer."),
            block_completed("final"),
            reasoning_completed("thinking live"),
            done(),
        ],
    ));
    let (tx, mut rx) = mpsc::channel(16);

    stream_round(
        provider,
        ChatRequest::new_user("test", "test-model"),
        0,
        KernelModelCallMode::WorkingLoop,
        None,
        Some(&tx),
        None,
        None,
    )
    .await
    .expect("duplicate completion for known closed block should be ignored");

    let mut saw_thinking_delta = false;
    let mut saw_final_delta = false;
    while let Ok(event) = rx.try_recv() {
        match event.payload {
            AgentKernelEventPayload::ThinkingDelta(data) => {
                if data.delta == "thinking live" {
                    saw_thinking_delta = true;
                }
            }
            AgentKernelEventPayload::AssistantTextDelta(data) if data.delta == "Final answer." => {
                saw_final_delta = true;
            }
            _ => {}
        }
    }

    assert!(saw_thinking_delta);
    assert!(saw_final_delta);
}

#[tokio::test]
async fn tool_progress_delta_maps_to_kernel_tool_progress() {
    let provider = Arc::new(ScriptedModelBlockProvider::new(
        "tool-progress",
        vec![
            tool_started(0, "call_progress", Some("read")),
            tool_progress_delta("tool_call_0", "reading file"),
            tool_args_delta("tool_call_0", "{\"path\":\"/tmp/a\"}"),
            block_completed("tool_call_0"),
            ModelBlockStreamEvent::Done {
                finish_reason: Some("tool_calls".to_string()),
                usage: None,
            },
        ],
    ));
    let (tx, mut rx) = mpsc::channel(16);

    stream_round(
        provider,
        ChatRequest::new_user("test", "test-model"),
        0,
        KernelModelCallMode::WorkingLoop,
        None,
        Some(&tx),
        None,
        None,
    )
    .await
    .expect("tool progress should stream");

    let mut progress = None;
    while let Ok(event) = rx.try_recv() {
        if let AgentKernelEventPayload::ToolProgressDelta(data) = event.payload {
            progress = Some(data);
            break;
        }
    }
    let progress = progress.expect("tool progress delta should be emitted");
    assert_eq!(progress.call_id, "call_progress");
    assert_eq!(progress.tool_name, "read");
    assert_eq!(progress.message, "reading file");
    assert_eq!(progress.progress_kind, ToolProgressKind::Status);
}

#[tokio::test]
async fn summary_ignores_unrequested_tool_blocks_without_opening_a_tool() {
    let provider = Arc::new(ScriptedModelBlockProvider::new(
        "summary",
        vec![
            tool_started(0, "ignored", Some("Read")),
            tool_progress_delta("tool_call_0", "reading file"),
            tool_args_delta("tool_call_0", "{}"),
            block_completed("tool_call_0"),
            tool_calls_done(),
        ],
    ));
    let (tx, mut rx) = mpsc::channel(16);
    let summary = stream_round(
        provider,
        ChatRequest::new_user("test", "test-model"),
        0,
        KernelModelCallMode::Finalization,
        None,
        Some(&tx),
        None,
        None,
    )
    .await
    .unwrap();
    assert!(summary.tool_calls.is_empty());
    assert!(summary.content.is_empty());
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn test_stream_round_normalizes_empty_tool_call_id_before_emitting_start_event() {
    let provider = Arc::new(ScriptedModelBlockProvider::new(
        "streaming-tool-call-id",
        vec![
            tool_started(0, "", Some("MemorySearch")),
            tool_args_delta("tool_call_0", &json!({"query": "talos项目"}).to_string()),
            block_completed("tool_call_0"),
            tool_calls_done(),
        ],
    ));
    let request = ChatRequest::new_user("Search workspace memory", "streaming-tool-call-id");
    let (tx, mut rx) = mpsc::channel(8);

    let result = stream_round(
        provider,
        request,
        0,
        KernelModelCallMode::WorkingLoop,
        None,
        Some(&tx),
        None,
        None,
    )
    .await
    .expect("stream round should succeed");

    assert_eq!(result.tool_calls.len(), 1);
    assert_eq!(result.tool_calls[0].id, "tool-0-0");

    let mut started_call_id = None;
    while let Ok(event) = rx.try_recv() {
        if let AgentKernelEventPayload::ToolCallStart(data) = event.payload {
            started_call_id = Some(data.call_id);
            break;
        }
    }

    assert_eq!(started_call_id.as_deref(), Some("tool-0-0"));
}

#[tokio::test]
async fn streamed_tool_blocks_execute_in_model_index_order() {
    let question_arguments = serde_json::json!({
        "header": "Order",
        "question": "Which option?",
        "options": [
            {"id": "first", "label": "First", "description": "Choose first"},
            {"id": "second", "label": "Second", "description": "Choose second"}
        ]
    })
    .to_string();
    let mut events = Vec::new();
    for index in 0..3 {
        events.push(ModelBlockStreamEvent::BlockStarted(
            ModelBlockStarted::tool_call(
                index,
                Some(format!("call-{index}")),
                Some("AskUserQuestion".to_string()),
            ),
        ));
        events.push(ModelBlockStreamEvent::BlockDelta {
            model_item_id: format!("tool_call_{index}"),
            delta: ModelBlockDelta::ToolArguments {
                delta: question_arguments.clone(),
            },
        });
    }
    for index in [2, 1, 0] {
        events.push(block_completed(&format!("tool_call_{index}")));
    }
    events.push(ModelBlockStreamEvent::Done {
        finish_reason: Some("tool_calls".to_string()),
        usage: None,
    });
    let provider = Arc::new(ScriptedModelBlockProvider::new(
        "reverse-tool-completion",
        events,
    ));
    let registry = Arc::new(ToolRegistry::new());
    talos_tools::register_core_local_tools(registry.as_ref());
    let workspace_dir = test_workspace_dir();
    let config = Arc::new(AgentKernelConfig {
        workspace_dir: workspace_dir.to_string_lossy().into_owned(),
        ..AgentKernelConfig::default()
    });

    let result = stream_round(
        provider,
        ChatRequest::new_user("test", "test-model"),
        0,
        KernelModelCallMode::WorkingLoop,
        None,
        None,
        Some(StreamingToolExecutionConfig {
            execution_mode: ToolExecutionMode::Sequential,
            max_parallelism: 1,
            execution_context: ToolExecutionContext {
                registration: None,
                browser_uploads: Vec::new(),
                session_id: "ordered-stream".to_string(),
                turn_id: "turn-ordered-stream".to_string(),
                provider_kind: talos_types::AgentProviderKind::Kernel,
                bound_agent_id: None,
                workspace_id: "default".to_string(),
                user_id: "user-1".to_string(),
                project_root: None,
                kernel_config: config,
                user_action_responses: HashMap::new(),
                unavailable_tools: Default::default(),
                sandbox_approval_fingerprints: HashMap::new(),
                command_risk_assessor: None,
                run_tasks: crate::test_run_tasks(),
            },
            tool_registry: registry,
        }),
        None,
    )
    .await
    .expect("streamed tools should execute");

    assert_eq!(result.streamed_tool_outputs.len(), 1);
    assert_eq!(result.streamed_tool_outputs[0].call_id, "call-0");
    assert!(result.streamed_tool_outputs[0].outcome.pending().is_some());
}

async fn assert_streamed_text(
    provider: ScriptedModelBlockProvider,
    round: u32,
    prompt: &str,
    capacity: usize,
    expected_phase: AssistantTextPhase,
    expected_text: &str,
) -> (GeneralTurnStepResult, Option<AssistantTextPhase>, bool) {
    let (stream_tx, mut rx) = mpsc::channel(capacity);
    let request = GeneralTurnStepRequest {
        trajectory: None,
        round,
        call_mode: KernelModelCallMode::WorkingLoop,
        model: provider.default_model(),
        max_tokens: None,
        messages: vec![ChatMessage::user(prompt)],
        tool_definitions: Vec::new(),
        parallel_tool_calls: false,
        reasoning_effort: None,
        speed: Default::default(),
        pre_final_execution_summary: None,
        stream_tx: Some(stream_tx),
        streaming_tool_execution: None,
    };
    let step = execute_general_turn_step(request, Arc::new(provider))
        .await
        .expect("step should succeed");
    let mut started = None;
    let mut committed = None;
    let mut text = String::new();
    let mut completed = false;
    while let Ok(event) = rx.try_recv() {
        match event.payload {
            AgentKernelEventPayload::AssistantTextStarted(data) => {
                assert_eq!(data.round, Some(round));
                started = Some(data.phase);
            }
            AgentKernelEventPayload::AssistantTextDelta(data) => text.push_str(&data.delta),
            AgentKernelEventPayload::AssistantTextCompleted(_) => completed = true,
            AgentKernelEventPayload::AssistantTextCommitted(data) => committed = Some(data.phase),
            _ => {}
        }
    }
    assert_eq!(
        started.expect("assistant text should start"),
        expected_phase
    );
    assert_eq!(text, expected_text);
    (step, committed, completed)
}

#[tokio::test]
async fn test_execute_step_streams_tool_preface_as_commentary() {
    let workspace_dir = test_workspace_dir();
    let file_path = workspace_dir.join("sample.txt");
    std::fs::write(&file_path, "streamed content").expect("sample file should exist");
    let (step, committed, _) = assert_streamed_text(
        read_tool_provider(&file_path.to_string_lossy()),
        3,
        "Read the sample file",
        16,
        AssistantTextPhase::Unknown,
        "Inspecting a file.",
    )
    .await;
    assert_eq!(
        step.disposition,
        GeneralTurnStepDisposition::ContinueWithTools
    );
    assert!(!step.final_answer_streamed);
    assert_eq!(committed, Some(AssistantTextPhase::Commentary));
}

#[tokio::test]
async fn test_execute_step_streams_direct_answer_as_final_answer_after_round_done() {
    let provider = ScriptedModelBlockProvider::new(
        "direct-streaming-answer",
        answer_events("Direct answer.", ModelOutputPhase::Unknown, None),
    );
    let (step, committed, completed) = assert_streamed_text(
        provider,
        4,
        "Answer directly",
        8,
        AssistantTextPhase::Unknown,
        "Direct answer.",
    )
    .await;
    assert_eq!(step.disposition, GeneralTurnStepDisposition::FinalResponse);
    assert!(step.final_answer_streamed);
    assert_eq!(committed, Some(AssistantTextPhase::FinalAnswer));
    assert!(completed);
}

#[tokio::test]
async fn test_execute_step_maps_provider_explicit_final_phase_to_final_answer() {
    let provider = ScriptedModelBlockProvider::new(
        "explicit-final-model-block",
        answer_events(
            "Explicit final.",
            ModelOutputPhase::FinalAnswer,
            Some("provider-final-1"),
        ),
    );
    let (step, _, _) = assert_streamed_text(
        provider,
        5,
        "Answer directly",
        8,
        AssistantTextPhase::FinalAnswer,
        "Explicit final.",
    )
    .await;
    assert_eq!(step.disposition, GeneralTurnStepDisposition::FinalResponse);
    assert!(step.final_answer_streamed);
}

#[tokio::test]
async fn test_run_general_turn_ends_loop_terminal_without_extra_finalization() {
    let provider = Arc::new(ScriptedModelBlockProvider::with_rounds(
        "direct-loop-terminal-streaming",
        vec![
            answer_events("Working answer.", ModelOutputPhase::Unknown, None),
            answer_events("Final summary.", ModelOutputPhase::Unknown, None),
        ],
    ));
    let tool_registry = Arc::new(ToolRegistry::new());
    let workspace_dir = test_workspace_dir();
    let memory_store = Arc::new(TestMemoryStore::new());
    let mut config = workspace_kernel_config(&workspace_dir);
    config.prompt.bootstrap.enabled = false;
    let (tx, mut rx) = mpsc::channel(16);
    let mut ctx = build_ctx_with_stream(Some(tx));

    let result = run_general_turn(
        &mut ctx,
        "talos",
        "assistant",
        "Answer directly",
        provider.clone(),
        tool_registry.clone(),
        tool_registry,
        memory_store,
        &config,
        skill_options_from_config(&workspace_dir, &config),
    )
    .await
    .expect("general turn should succeed");

    assert_eq!(result.output_text(), "Working answer.");
    assert_eq!(provider.requests.lock().unwrap().len(), 1);

    let mut phases = Vec::new();
    let mut committed_phases = Vec::new();
    let mut deltas = Vec::new();
    while let Ok(event) = rx.try_recv() {
        match event.payload {
            AgentKernelEventPayload::AssistantTextStarted(data) => {
                phases.push(data.phase);
            }
            AgentKernelEventPayload::AssistantTextDelta(data) => deltas.push(data.delta),
            AgentKernelEventPayload::AssistantTextCommitted(data) => {
                committed_phases.push(data.phase);
            }
            _ => {}
        }
    }

    assert_eq!(phases, vec![AssistantTextPhase::Unknown]);
    assert_eq!(committed_phases, vec![AssistantTextPhase::FinalAnswer]);
    assert_eq!(deltas, vec!["Working answer."]);
}

#[tokio::test]
async fn streamed_and_collected_tools_use_the_same_small_result_budget() {
    let workspace = test_workspace_dir();
    let mut config = workspace_kernel_config(&workspace);
    config.tool_result_max_bytes = 1024;
    let registry = super::tool_loop_tests::large_output_registry();
    let mut prepared = prepared_general_turn(
        "budget",
        "turn",
        vec![ChatMessage::user("Inspect")],
        "budget",
        None,
    );
    let collected = execute_general_turn_loop(
        prepared.clone(),
        Arc::new(ScriptedProvider::new("budget", |round, request| {
            if round == 0 {
                Ok(tool_response(
                    request.model,
                    "",
                    ReasoningOutput::default(),
                    vec![FunctionCall::new("large", "LargeOutput", json!({}))],
                ))
            } else {
                Ok(stop_response(request.model, "done"))
            }
        })),
        registry.clone(),
        &config,
    )
    .await
    .unwrap();
    let (tx, _rx) = mpsc::channel(64);
    prepared.stream_tx = Some(tx);
    let provider = ScriptedModelBlockProvider::with_rounds(
        "budget",
        vec![
            vec![
                tool_started(0, "large", Some("LargeOutput")),
                tool_args_delta("tool_call_0", "{}"),
                block_completed("tool_call_0"),
                tool_calls_done(),
            ],
            answer_events("done", ModelOutputPhase::Unknown, None),
        ],
    );
    let streamed = execute_general_turn_loop(prepared, Arc::new(provider), registry, &config)
        .await
        .unwrap();
    let content = |result: &ExecutedTurnArtifacts| {
        result
            .context
            .messages()
            .find(|m| m.tool_call_id.as_deref() == Some("large"))
            .unwrap()
            .content
            .clone()
    };
    assert_eq!(streamed.metrics.tool_successes, 1, "{}", content(&streamed));
    assert!(content(&streamed).len() <= config.tool_result_max_bytes);
    assert_eq!(content(&streamed), content(&collected));
}

#[tokio::test]
async fn streamed_answer_before_steer_does_not_hide_a_later_fallback() {
    #[derive(Debug)]
    struct SteerOnce(AtomicUsize);
    #[async_trait]
    impl crate::TurnInputs for SteerOnce {
        async fn take(
            &self,
            boundary: crate::InputBoundary,
        ) -> TalosResult<(Vec<crate::UserInput>, bool)> {
            let first = boundary == crate::InputBoundary::FinalAnswer
                && self.0.fetch_add(1, Ordering::SeqCst) == 0;
            let inputs = first.then(|| crate::UserInput {
                text: "Continue".into(),
                ..Default::default()
            });
            Ok((inputs.into_iter().collect(), false))
        }
        async fn prepare(&self, input: crate::UserInput) -> TalosResult<crate::ActiveTurnInput> {
            Ok(test_active_input(input))
        }
    }
    for empty in [
        vec![done()],
        answer_events(" ", ModelOutputPhase::Unknown, None),
    ] {
        let (tx, mut rx) = mpsc::channel(64);
        let mut prepared = prepared_general_turn(
            "steer",
            "turn",
            vec![ChatMessage::user("Begin")],
            "steer",
            None,
        );
        prepared.inputs = Some(Arc::new(SteerOnce(AtomicUsize::new(0))));
        prepared.stream_tx = Some(tx);
        let provider = ScriptedModelBlockProvider::with_rounds(
            "steer",
            vec![
                answer_events("First", ModelOutputPhase::Unknown, None),
                empty,
            ],
        );
        let result = execute_general_turn_loop(
            prepared,
            Arc::new(provider),
            Arc::new(ToolRegistry::new()),
            &AgentKernelConfig::default(),
        )
        .await
        .unwrap();
        let mut deltas = vec![];
        while let Ok(event) = rx.try_recv() {
            if let AgentKernelEventPayload::AssistantTextDelta(data) = event.payload {
                if !data.delta.trim().is_empty() {
                    deltas.push(data.delta);
                }
            }
        }
        assert_eq!(deltas, ["First", &result.output_text]);
    }
}
