use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_protocol::{AttachmentReader, ResolvedAttachment, TurnFileScope};
use chrono::Utc;
use talos_agent::{
    AgentContext, AgentEventPipeline, AgentEventReducer, AgentFuture, AgentInputParams,
    AgentResult, AgentRunCheckpoint, AgentRunIntent, AgentRunParams, AgentRunSettlement,
    AgentSessionContext, AgentUserContentKind, SessionHistoryReadParams, SessionHistoryReadTurn,
    SessionHistoryReader,
};
use talos_agent_api::{
    AgentAssistantText, AgentAssistantTextPhase, AgentContinuationRef, AgentEvent,
    AgentEventPayload, AgentMessage, AgentMessageBlock, AgentMessageBlockContent,
    AgentMessageBlockStatus, AgentMessageRole, AgentMessageStatus, AgentPendingInput,
    AgentToolCall, AgentToolCallArguments, AgentTurnRef, AgentTurnStarted, AgentUserContent,
};
use talos_agent_kernel::{
    EventAuthor, ExecutionBranch, KernelMemoryProgressStore, KernelSessionArtifactStore,
    KernelTranscriptEvent, KernelTranscriptPayload, KernelTranscriptUserActionRequestPayload,
    UserInput,
};
use talos_agent_provider_kernel::{
    empty_skill_roots_resolver, FileKernelSessionArtifactStore, KernelAgentProvider,
    KernelAgentProviderParams,
};
use talos_config::{AgentKernelConfig, EffectiveWorkspace, ModelInputKind, ProviderModelConfig};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_llm_provider::{
    Attachment, AttachmentUsage, ChatRequest, ChatResponse, ChatStream, FunctionCall, LlmProvider,
    LlmProviderRouter, ModelBlockCompleted, ModelBlockDelta, ModelBlockStarted, ModelBlockStream,
    ModelBlockStreamEvent, ModelOutputPhase, ReasoningOutput, Role, Usage,
};
use talos_memory::{
    DreamMemoryDate, DreamMemoryDayRevision, DreamMemoryDaySnapshot, DreamMemoryFormationStore,
    DreamMemoryWriteRequest, MemoryAgentId, MemoryScope, UserWorkspaceMemoryDocument,
    UserWorkspaceMemoryEntry, UserWorkspaceMemoryEntryQuery, UserWorkspaceMemoryProducer,
    UserWorkspaceMemoryReader, UserWorkspaceMemorySnapshot,
};
use talos_service::create_agent_harness;
use talos_store::SqliteExecutionStore;
use talos_tools::{AskUserQuestionTool, ToolRegistry};
use talos_types::{
    ModelInfo, ModelRef, ModelSelection, PendingUserAction, QuestionAnswer, QuestionOption,
    QuestionParams, SessionTreeIdentity, TurnExecutionMetrics, UserActionParams,
    UserActionResponse, UserActionState, UserPermissionMode,
};

const QUESTION_TOOL: &str = "AskUserQuestion";
const FOLLOW_UP: &str = "Review the attached note after answering.";

struct StaticRouter(Arc<dyn LlmProvider>);

#[derive(Default)]
struct TextProvider {
    stream_calls: AtomicU64,
    requests: Option<Mutex<Vec<ChatRequest>>>,
}

struct NoopDreamMemoryStore;
struct MissingUserWorkspaceMemory;
struct EmptyHistory;

#[derive(Default)]
struct MemoryProgress {
    processed_until_event_seq: AtomicU64,
}

#[async_trait::async_trait]
impl KernelMemoryProgressStore for MemoryProgress {
    async fn processed_until_event_seq(&self, _session_id: &str) -> TalosResult<u64> {
        Ok(self.processed_until_event_seq.load(Ordering::SeqCst))
    }

    async fn advance_processed_until_event_seq(
        &self,
        _session_id: &str,
        expected_until_seq: u64,
        next_until_seq: u64,
    ) -> TalosResult<()> {
        self.processed_until_event_seq
            .compare_exchange(
                expected_until_seq,
                next_until_seq,
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .map(|_| ())
            .map_err(|current| {
                TalosError::new(
                    ErrorCode::Conflict,
                    format!(
                        "memory cursor conflict: expected {expected_until_seq}, current {current}"
                    ),
                )
            })
    }
}

impl SessionHistoryReader for EmptyHistory {
    fn read(
        &self,
        _params: SessionHistoryReadParams,
    ) -> AgentFuture<'_, AgentResult<Vec<SessionHistoryReadTurn>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

#[async_trait::async_trait]
impl LlmProvider for TextProvider {
    fn name(&self) -> &str {
        "test"
    }

    fn default_model(&self) -> String {
        "model".to_string()
    }

    async fn chat(&self, request: ChatRequest) -> TalosResult<ChatResponse> {
        Ok(ChatResponse {
            content: "provider answer".to_string(),
            reasoning: ReasoningOutput::default(),
            model: request.model,
            usage: Usage::default(),
            finish_reason: Some("stop".to_string()),
            tool_calls: None,
        })
    }

    async fn stream(&self, _request: ChatRequest) -> TalosResult<ChatStream> {
        let (_sender, receiver) = tokio::sync::mpsc::channel(1);
        Ok(ChatStream { rx: receiver })
    }

    fn validate_attachments(
        &self,
        _model: &str,
        attachments: &[Attachment],
    ) -> TalosResult<AttachmentUsage> {
        talos_llm_provider::validate_inline_attachments(attachments, |file| {
            file.media_type == "application/pdf"
        })
    }

    async fn stream_model_blocks(&self, request: ChatRequest) -> TalosResult<ModelBlockStream> {
        if let Some(requests) = &self.requests {
            requests.lock().unwrap().push(request);
        }
        let (sender, receiver) = tokio::sync::mpsc::channel(4);
        let stream_call = self.stream_calls.fetch_add(1, Ordering::SeqCst);
        tokio::spawn(async move {
            sender
                .send(Ok(ModelBlockStreamEvent::BlockStarted(
                    ModelBlockStarted::assistant_text(None, ModelOutputPhase::Unknown),
                )))
                .await
                .unwrap();
            let (chunk, chunk_count) = if stream_call == 0 {
                ("x", 300)
            } else {
                ("provider answer", 1)
            };
            for _ in 0..chunk_count {
                sender
                    .send(Ok(ModelBlockStreamEvent::BlockDelta {
                        model_item_id: "assistant_text".to_string(),
                        delta: ModelBlockDelta::AssistantText {
                            delta: chunk.to_string(),
                        },
                    }))
                    .await
                    .unwrap();
            }
            sender
                .send(Ok(ModelBlockStreamEvent::BlockCompleted(
                    ModelBlockCompleted {
                        model_item_id: "assistant_text".to_string(),
                    },
                )))
                .await
                .unwrap();
            sender
                .send(Ok(ModelBlockStreamEvent::Done {
                    finish_reason: Some("stop".to_string()),
                    usage: Some(Usage::default()),
                }))
                .await
                .unwrap();
        });
        Ok(ModelBlockStream::new(receiver))
    }
}

impl LlmProviderRouter for StaticRouter {
    fn provider_for(&self, _model_ref: &ModelRef) -> TalosResult<Arc<dyn LlmProvider>> {
        Ok(self.0.clone())
    }
}

impl DreamMemoryFormationStore for NoopDreamMemoryStore {
    fn read_day<'a>(
        &'a self,
        _scope: &'a MemoryScope,
        date: DreamMemoryDate,
    ) -> Pin<Box<dyn Future<Output = TalosResult<DreamMemoryDaySnapshot>> + Send + 'a>> {
        Box::pin(async move {
            Ok(DreamMemoryDaySnapshot::new(
                date,
                DreamMemoryDayRevision::Missing,
                Vec::new(),
            ))
        })
    }

    fn write<'a>(
        &'a self,
        _scope: &'a MemoryScope,
        _request: DreamMemoryWriteRequest,
    ) -> Pin<Box<dyn Future<Output = TalosResult<()>> + Send + 'a>> {
        Box::pin(async { Ok(()) })
    }
}

impl UserWorkspaceMemoryReader for MissingUserWorkspaceMemory {
    fn read<'a>(
        &'a self,
        _scope: &'a MemoryScope,
    ) -> Pin<Box<dyn Future<Output = TalosResult<UserWorkspaceMemorySnapshot>> + Send + 'a>> {
        Box::pin(async {
            Ok(UserWorkspaceMemorySnapshot::Missing {
                template: UserWorkspaceMemoryDocument::template(UserWorkspaceMemoryProducer::new(
                    MemoryAgentId::parse("agent-1").unwrap(),
                    1_784_251_800,
                ))
                .unwrap(),
            })
        })
    }

    fn get_entry<'a>(
        &'a self,
        _scope: &'a MemoryScope,
        _key: &'a str,
    ) -> Pin<Box<dyn Future<Output = TalosResult<Option<UserWorkspaceMemoryEntry>>> + Send + 'a>>
    {
        Box::pin(async { Ok(None) })
    }

    fn list_entries<'a>(
        &'a self,
        _scope: &'a MemoryScope,
        _query: UserWorkspaceMemoryEntryQuery,
    ) -> Pin<Box<dyn Future<Output = TalosResult<Vec<UserWorkspaceMemoryEntry>>> + Send + 'a>> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

struct UnexpectedAttachmentReader;

impl AttachmentReader for UnexpectedAttachmentReader {
    fn read<'a>(
        &'a self,
        _scope: &'a TurnFileScope,
        _file_ids: &'a [String],
    ) -> Pin<Box<dyn Future<Output = TalosResult<Vec<ResolvedAttachment>>> + Send + 'a>> {
        panic!("text-only input must not call the attachment reader")
    }
}

struct TestFileReader(AtomicBool);

impl AttachmentReader for TestFileReader {
    fn read<'a>(
        &'a self,
        scope: &'a TurnFileScope,
        file_ids: &'a [String],
    ) -> Pin<Box<dyn Future<Output = TalosResult<Vec<ResolvedAttachment>>> + Send + 'a>> {
        Box::pin(async move {
            assert_eq!(scope.owner_user_id, "user-1");
            assert_eq!(file_ids, ["file-1"]);
            if !self.0.load(Ordering::Relaxed) {
                return Err(TalosError::new(
                    ErrorCode::ResourceNotFound,
                    "Test attachment is unavailable",
                ));
            }
            Ok(vec![ResolvedAttachment {
                file_id: "file-1".into(),
                filename: "note.pdf".into(),
                media_type: "application/pdf".into(),
                size_bytes: 4,
                bytes: b"%PDF"[..].into(),
            }])
        })
    }
}

fn provider(workspace_root: &Path) -> KernelAgentProvider {
    provider_with_store(workspace_root, Arc::new(FileKernelSessionArtifactStore))
}

fn provider_with_store(
    workspace_root: &Path,
    session_artifact_store: Arc<dyn KernelSessionArtifactStore>,
) -> KernelAgentProvider {
    KernelAgentProvider::new(provider_params(workspace_root, session_artifact_store)).unwrap()
}

fn provider_params(
    workspace_root: &Path,
    session_artifact_store: Arc<dyn KernelSessionArtifactStore>,
) -> KernelAgentProviderParams {
    KernelAgentProviderParams {
        key: talos_agent::ProviderInstanceKey::Agent("agent-1".into()),
        name: "Test Agent".to_string(),
        description: "Kernel Provider contract test".to_string(),
        llm_provider_router: Arc::new(StaticRouter(Arc::new(TextProvider::default()))),
        tool_registry: Arc::new(ToolRegistry::new()),
        kernel_config: AgentKernelConfig {
            workspace_dir: workspace_root.display().to_string(),
            ..AgentKernelConfig::default()
        },
        skill_roots_resolver: empty_skill_roots_resolver(),
        session_artifact_store,
        session_history_reader: Arc::new(EmptyHistory),
        memory_progress_store: Arc::new(MemoryProgress::default()),
        dream_memory_store: Arc::new(NoopDreamMemoryStore),
        user_workspace_memory_reader: Arc::new(MissingUserWorkspaceMemory),
        attachment_reader: Arc::new(UnexpectedAttachmentReader),
        rich_input: vec![
            AgentUserContentKind::SkillSelection,
            AgentUserContentKind::File,
        ],
    }
}

fn context(identity: AgentTurnRef, workspace_root: &Path) -> AgentContext {
    AgentContext {
        tree_identity: SessionTreeIdentity::Primary,
        history_cursor: None,
        session: AgentSessionContext {
            definition: None,
            provider_kind: talos_types::AgentProviderKind::Kernel,
            bound_agent_id: Some("agent-1".into()),
            session_id: identity.session_id,
            workspace: workspace(workspace_root),
        },
        turn_id: identity.turn_id,
        project_id: None,
        working_directory: Some(workspace_root.to_path_buf()),
        environment: None,
        model: Some(ModelInfo::from_provider_model(
            "test".to_string(),
            ProviderModelConfig {
                name: "Model".to_string(),
                context_window: 32_768,
                ..ProviderModelConfig::new("model")
            },
        )),
        model_selection: ModelSelection::without_reasoning(ModelRef {
            provider: "test".to_string(),
            id: "model".to_string(),
        }),
        permission_mode: Some(UserPermissionMode::FullAccess),
    }
}

fn workspace(root: &Path) -> EffectiveWorkspace {
    EffectiveWorkspace {
        workspace_id: "workspace-1".to_string(),
        user_id: "user-1".to_string(),
        root: root.to_path_buf(),
    }
}

fn user_message() -> AgentMessage {
    AgentMessage {
        message_id: "message-1".to_string(),
        turn_id: "turn-1".to_string(),
        role: AgentMessageRole::User,
        status: AgentMessageStatus::Completed,
        blocks: vec![AgentMessageBlock {
            block_id: "block-1".to_string(),
            status: AgentMessageBlockStatus::Completed,
            content: AgentMessageBlockContent::UserContent(AgentUserContent::Text {
                text: "hello".to_string(),
            }),
            started_at: 1,
            completed_at: Some(1),
        }],
        created_at: 1,
        completed_at: Some(1),
    }
}

fn live_user_message() -> AgentMessage {
    AgentMessage {
        message_id: "message-2".to_string(),
        turn_id: "turn-1".to_string(),
        role: AgentMessageRole::User,
        status: AgentMessageStatus::Completed,
        blocks: vec![AgentMessageBlock {
            block_id: "block-2".to_string(),
            status: AgentMessageBlockStatus::Completed,
            content: AgentMessageBlockContent::UserContent(AgentUserContent::Text {
                text: "steer".to_string(),
            }),
            started_at: 2,
            completed_at: Some(2),
        }],
        created_at: 2,
        completed_at: Some(2),
    }
}

#[tokio::test]
async fn kernel_provider_keeps_streaming_while_live_input_waits_for_a_safe_boundary() {
    let temp_dir = tempfile::tempdir().unwrap();
    let provider = provider(temp_dir.path());
    let identity = AgentTurnRef::new("session-1", "turn-1");
    let journal = Arc::new(
        SqliteExecutionStore::open(&temp_dir.path().join("execution.sqlite"))
            .await
            .unwrap(),
    );
    let harness = create_agent_harness(
        talos_types::AgentProviderKind::Kernel,
        Some("agent-1"),
        provider,
        journal,
        Default::default(),
    );
    let context = context(identity, temp_dir.path());
    let execution = harness
        .start(AgentRunParams {
            session_input: None,
            subagent_limit: None,
            command: None,
            automation_origin: None,
            context,
            input: user_message(),
            intent: AgentRunIntent::Start,
        })
        .await
        .unwrap();
    let mut facts = execution.admission.events;
    execution.admission.permit.consume().await.unwrap();
    let mut progress = execution.events;
    loop {
        let event = progress.recv().await.expect("Provider progress must start");
        let started = matches!(event.payload, AgentEventPayload::MessageBlockDelta(_));
        facts.push(event);
        if started {
            break;
        }
    }
    let progress_drain = tokio::spawn(async move {
        while let Some(event) = progress.recv().await {
            facts.push(event);
        }
        facts
    });
    let admission = harness
        .submit_input(AgentInputParams {
            session_input: None,
            command: None,
            provider_kind: talos_types::AgentProviderKind::Kernel,
            bound_agent_id: Some("agent-1".into()),
            identity: AgentTurnRef::new("session-1", "turn-1"),
            input: live_user_message(),
        })
        .await
        .unwrap();
    let (input_result, settlement, facts) = tokio::time::timeout(Duration::from_secs(15), async {
        tokio::join!(
            admission.permit.consume(),
            execution.settlement.recv(),
            progress_drain
        )
    })
    .await
    .expect("live input and Turn must not deadlock at the event buffer boundary");
    input_result.unwrap();
    assert!(matches!(
        settlement.unwrap(),
        AgentRunSettlement::Finished { result: Ok(()), .. }
    ));
    let mut facts = facts.unwrap();
    facts.extend(admission.events);
    facts.sort_by_key(|event| event.sequence);
    let messages: Vec<_> = facts
        .into_iter()
        .filter_map(|event| match event.payload {
            AgentEventPayload::MessageCompleted(message) => Some(message),
            _ => None,
        })
        .collect();
    let final_text = messages
        .iter()
        .flat_map(|message| &message.blocks)
        .filter_map(|block| match &block.content {
            AgentMessageBlockContent::AssistantText(AgentAssistantText {
                phase: AgentAssistantTextPhase::FinalAnswer,
                text,
            }) => Some(text.as_str()),
            _ => None,
        })
        .next_back();
    assert_eq!(final_text, Some("provider answer"));
    let steer_position = messages
        .iter()
        .position(|message| message.message_id == live_user_message().message_id)
        .unwrap();
    let answer_position = messages
        .iter()
        .rposition(|message| {
            message.blocks.iter().any(|block| {
                matches!(
                    &block.content,
                    AgentMessageBlockContent::AssistantText(text)
                        if text.phase == AgentAssistantTextPhase::FinalAnswer
                )
            })
        })
        .unwrap();
    assert!(
        answer_position > steer_position,
        "the response to live input must follow it in canonical history"
    );
}

#[tokio::test]
async fn kernel_provider_clear_session_deletes_only_private_artifacts() {
    let temp_dir = tempfile::tempdir().unwrap();
    let artifact_store = Arc::new(FileKernelSessionArtifactStore);
    let mut transcript = KernelTranscriptEvent::new(
        "session-1",
        "turn-1",
        ExecutionBranch::ModelThinking,
        EventAuthor::Agent,
        KernelTranscriptPayload::SessionState {
            update: talos_agent_kernel::SessionStateUpdate::Compaction(
                talos_agent_kernel::SessionCompactionState::normal(),
            ),
        },
    );
    transcript.id = "transcript-1".to_string();
    transcript.timestamp = Utc::now();
    artifact_store
        .append_transcript_event(temp_dir.path(), &transcript)
        .await
        .unwrap();
    let harness = create_agent_harness(
        talos_types::AgentProviderKind::Kernel,
        Some("agent-1"),
        provider_with_store(temp_dir.path(), artifact_store.clone()),
        Arc::new(
            SqliteExecutionStore::open(&temp_dir.path().join("execution.sqlite"))
                .await
                .unwrap(),
        ),
        Default::default(),
    );
    harness
        .clear_session(
            AgentSessionContext {
                definition: None,
                provider_kind: talos_types::AgentProviderKind::Kernel,
                bound_agent_id: Some("agent-1".into()),
                session_id: "session-1".to_string(),
                workspace: workspace(temp_dir.path()),
            },
            Default::default(),
        )
        .await
        .unwrap();

    assert_eq!(
        artifact_store
            .load_transcript_events(temp_dir.path(), "session-1", None, None)
            .await
            .unwrap(),
        Vec::new()
    );
}

#[tokio::test]
async fn persisted_input_reaches_model_after_both_questions() {
    exercise_resume(true).await;
}

#[tokio::test]
async fn missing_attachment_fails_only_after_the_original_batch() {
    exercise_resume(false).await;
}

async fn exercise_resume(attachment_available: bool) {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    let identity = AgentTurnRef::new("session-1", "turn-1");
    let mut context = context(identity.clone(), root);
    context.model.as_mut().unwrap().model.input = vec![ModelInputKind::File];
    let store = Arc::new(FileKernelSessionArtifactStore);
    let reader = Arc::new(TestFileReader(AtomicBool::new(false)));
    let model = Arc::new(TextProvider {
        requests: Some(Mutex::new(Vec::new())),
        ..Default::default()
    });
    let mut params = provider_params(root, store.clone());
    params.attachment_reader = reader.clone();
    params.llm_provider_router = Arc::new(StaticRouter(model.clone()));
    params.tool_registry.register(Arc::new(AskUserQuestionTool));
    let provider = KernelAgentProvider::new(params).unwrap();

    let journal = Arc::new(
        SqliteExecutionStore::open(&root.join("execution.sqlite"))
            .await
            .unwrap(),
    );
    let checkpoint = persist_first_question(root, &context, store.as_ref(), journal.as_ref()).await;
    let mut reducer = AgentEventReducer::from_checkpoint(identity, checkpoint.clone()).unwrap();
    let (events, waiting) = resume(&provider, &context, journal.clone(), "action-1", 2).await;
    for event in events {
        reducer.apply(event).unwrap();
    }
    let AgentRunSettlement::WaitingForInput { event, .. } = waiting else {
        panic!("the second question must remain available even when its deferred attachment is missing");
    };
    let AgentEventPayload::WaitingForInput(AgentPendingInput::UserAction { action }) =
        &event.payload
    else {
        panic!("expected second question");
    };
    assert_eq!(action.call_id, "call-2");
    assert!(model.requests.as_ref().unwrap().lock().unwrap().is_empty());
    let next_action_id = action.action_id.clone();
    reducer.apply(event).unwrap();

    reader.0.store(attachment_available, Ordering::Relaxed);
    let (events, finished) = resume(&provider, &context, journal.clone(), &next_action_id, 3).await;
    let AgentRunSettlement::Finished { result, .. } = finished else {
        panic!("the second answer must finish this execution");
    };
    for event in events {
        reducer.apply(event).unwrap();
    }
    let messages = reducer.checkpoint().messages;
    let resolved_calls: Vec<_> = messages
        .iter()
        .flat_map(|message| &message.blocks)
        .filter_map(|block| match &block.content {
            AgentMessageBlockContent::ToolResult(result) => Some(result.call_id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(resolved_calls, ["call-1", "call-2"]);
    let requests = model.requests.as_ref().unwrap().lock().unwrap();
    if !attachment_available {
        assert!(result.unwrap_err().is_code(ErrorCode::ResourceNotFound));
        assert!(requests.is_empty());
        return;
    }
    result.unwrap();
    let [request] = requests.as_slice() else {
        panic!("expected one resumed model request")
    };
    let messages = &request.messages;
    let last_result = messages
        .iter()
        .position(|message| message.tool_call_id.as_deref() == Some("call-2"))
        .unwrap();
    assert_eq!(
        messages[last_result - 1].tool_call_id.as_deref(),
        Some("call-1")
    );
    assert_eq!(
        (
            messages[last_result + 1].role,
            messages[last_result + 1].content.as_str()
        ),
        (Role::User, FOLLOW_UP)
    );
    assert_eq!(
        messages
            .iter()
            .filter(|message| message.content == FOLLOW_UP)
            .count(),
        1
    );
    let [attachment] = messages[last_result + 1].attachments.as_deref().unwrap() else {
        panic!("expected one resolved PDF");
    };
    assert_eq!(attachment.file_id.as_deref(), Some("file-1"));
    assert_eq!(attachment.bytes.as_ref(), b"%PDF");
}

async fn resume(
    provider: &KernelAgentProvider,
    context: &AgentContext,
    journal: Arc<SqliteExecutionStore>,
    action_id: &str,
    message_number: u32,
) -> (Vec<AgentEvent>, AgentRunSettlement) {
    let mut answer = user_message();
    answer.message_id = format!("answer-{message_number}");
    answer.blocks[0].block_id = format!("answer-block-{message_number}");
    answer.blocks[0].content =
        AgentMessageBlockContent::UserContent(AgentUserContent::UserActionResponse {
            action_id: action_id.into(),
            response: UserActionResponse::Question(QuestionAnswer::SelectedOption {
                option_id: "review".into(),
            }),
        });
    let harness = create_agent_harness(
        talos_types::AgentProviderKind::Kernel,
        Some("agent-1"),
        provider.clone(),
        journal,
        Default::default(),
    );
    let mut execution = harness
        .start(AgentRunParams {
            session_input: None,
            subagent_limit: None,
            command: None,
            automation_origin: None,
            context: context.clone(),
            input: answer,
            intent: AgentRunIntent::RespondUserAction,
        })
        .await
        .unwrap();
    execution.admission.permit.consume().await.unwrap();
    let mut events = execution.admission.events;
    let (settlement, ()) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(execution.settlement.recv(), async {
            while let Some(event) = execution.events.recv().await {
                events.push(event);
            }
        })
    })
    .await
    .expect("the resumed turn must settle");
    (events, settlement.unwrap())
}

async fn persist_first_question(
    root: &Path,
    context: &AgentContext,
    store: &FileKernelSessionArtifactStore,
    journal: &SqliteExecutionStore,
) -> AgentRunCheckpoint {
    let identity = context.identity();
    let (pipeline, sink, mut events) = AgentEventPipeline::fresh(identity.clone());
    let started = pipeline
        .record(AgentEventPayload::TurnStarted(AgentTurnStarted {}))
        .await
        .unwrap();
    let input = user_message();
    let mut admission = vec![started];
    admission.extend(pipeline.record_user_message(input.clone()).await.unwrap());
    let initial_checkpoint = pipeline.checkpoint().await;
    let command = agent_protocol::AgentExecutionCommand::Run {
        params: Box::new(AgentRunParams {
            session_input: None,
            subagent_limit: None,
            command: None,
            automation_origin: None,
            context: context.clone(),
            input,
            intent: AgentRunIntent::Start,
        }),
    };
    journal
        .admit(&context.session, &command, admission, &initial_checkpoint)
        .await
        .unwrap();
    let message = sink.start_message(AgentMessageRole::Agent).await.unwrap();
    let params = QuestionParams {
        header: "Review".into(),
        question: "Should I review the note?".into(),
        options: [
            ("review", "Review", "Read the note"),
            ("skip", "Skip", "Leave the note unread"),
        ]
        .into_iter()
        .map(|(id, label, description)| QuestionOption {
            id: id.into(),
            label: label.into(),
            description: description.into(),
        })
        .collect(),
    };
    let arguments = serde_json::to_value(&params).unwrap();
    let calls =
        ["call-1", "call-2"].map(|id| FunctionCall::new(id, QUESTION_TOOL, arguments.clone()));
    let mut blocks = Vec::new();
    for call in &calls {
        blocks.push(
            sink.start_block(
                &message,
                AgentMessageBlockContent::ToolCall(AgentToolCall {
                    call_id: call.id.clone(),
                    name: call.name.clone(),
                    arguments: AgentToolCallArguments::Complete {
                        value: arguments.clone().into(),
                    },
                    progress: vec![],
                }),
            )
            .await
            .unwrap(),
        );
    }
    let block_id = blocks[0].block_id().to_string();
    let action_id = "action-1";
    let waiting = pipeline
        .record(AgentEventPayload::WaitingForInput(
            AgentPendingInput::UserAction {
                action: PendingUserAction {
                    action_id: action_id.into(),
                    call_id: "call-1".into(),
                    item_id: Some(block_id.clone()),
                    state: UserActionState::Pending,
                    params: UserActionParams::Question(params.clone()),
                },
            },
        ))
        .await
        .unwrap();

    let mut payload = KernelTranscriptUserActionRequestPayload {
        action_id: action_id.into(),
        call_id: "call-1".into(),
        tool_name: QUESTION_TOOL.into(),
        arguments: arguments.into(),
        params: UserActionParams::Question(params),
        sandbox_request_fingerprint: None,
        reasoning_continuation: None,
        tool_calls: calls.to_vec(),
        tool_messages: vec![],
        deferred_tool_calls: vec![calls[1].clone()],
        deferred_inputs: vec![UserInput {
            text: FOLLOW_UP.into(),
            file_ids: vec!["file-1".into()],
        }],
    };
    for _ in 0..2 {
        store
            .append_transcript_event(
                root,
                &KernelTranscriptEvent::new(
                    &identity.session_id,
                    &identity.turn_id,
                    ExecutionBranch::ReactiveLoop,
                    EventAuthor::System,
                    KernelTranscriptPayload::UserActionRequest {
                        payload: Box::new(payload.clone()),
                    },
                ),
            )
            .await
            .unwrap();
        // A newer request with the same call ID cannot replace this action.
        payload.action_id = "other-action".into();
        payload.deferred_inputs.clear();
    }

    let reference = AgentContinuationRef {
        opaque_id: serde_json::to_string(&serde_json::json!({
            "version": 1,
            "actionId": action_id,
            "callId": "call-1",
            "toolName": QUESTION_TOOL,
            "messageId": message.message_id(),
            "blockId": block_id,
            "executionMetrics": TurnExecutionMetrics {
                model_rounds: 1,
                tool_calls: 2,
                ..Default::default()
            },
        }))
        .unwrap(),
    };
    let checkpoint = pipeline.checkpoint().await;
    let mut progress = Vec::new();
    while let Ok(event) = events.try_recv() {
        progress.push(event);
    }
    journal
        .record_waiting_continuation(
            &context.session,
            &waiting.identity,
            waiting.sequence,
            &reference,
        )
        .await
        .unwrap();
    progress.push(waiting);
    journal
        .append(
            &context.session,
            progress,
            &checkpoint,
            Some(agent_protocol::AgentExecutionSettlement::WaitingForInput {
                metrics: checkpoint.metrics.clone(),
            }),
        )
        .await
        .unwrap();
    checkpoint
}
