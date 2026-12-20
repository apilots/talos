use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_protocol::{AttachmentReader, ResolvedAttachment, TurnFileScope};
use chrono::Utc;
use talos_agent::{
    create_agent_harness, AgentContext, AgentFuture, AgentInputParams, AgentResult, AgentRunParams,
    AgentRunSettlement, AgentSessionContext, AgentUserContentKind, SessionHistoryReadParams,
    SessionHistoryReader,
};
use talos_agent_api::{
    AgentAssistantText, AgentAssistantTextPhase, AgentEventPayload, AgentMessage,
    AgentMessageBlock, AgentMessageBlockContent, AgentMessageBlockStatus, AgentMessageRole,
    AgentMessageStatus, AgentTurnRef, AgentUserContent,
};
use talos_agent_kernel::{
    EventAuthor, ExecutionBranch, KernelMemoryProgressStore, KernelSessionArtifactStore,
    KernelTranscriptEvent, KernelTranscriptPayload,
};
use talos_config::{AgentKernelConfig, EffectiveWorkspace, ProviderModelConfig};
use talos_error::TalosResult;
use talos_llm_provider::{
    Attachment, AttachmentUsage, ChatRequest, ChatResponse, ChatStream, LlmProvider,
    LlmProviderRouter, ModelBlockCompleted, ModelBlockDelta, ModelBlockStarted, ModelBlockStream,
    ModelBlockStreamEvent, ModelOutputPhase, ReasoningOutput, Usage,
};
use talos_memory::{
    DreamMemoryDate, DreamMemoryDayRevision, DreamMemoryDaySnapshot, DreamMemoryFormationStore,
    DreamMemoryWriteRequest, MemoryAgentId, MemoryScope, UserWorkspaceMemoryDocument,
    UserWorkspaceMemoryEntry, UserWorkspaceMemoryEntryQuery, UserWorkspaceMemoryProducer,
    UserWorkspaceMemoryReader, UserWorkspaceMemorySnapshot,
};
use talos_skills::SkillRoots;
use talos_tools::ToolRegistry;
use talos_types::{ModelInfo, ModelRef, ModelSelection, UserPermissionMode};

use super::*;
use crate::FileKernelSessionArtifactStore;

#[path = "persisted_resume_tests.rs"]
mod persisted_resume_tests;

struct StaticRouter(Arc<dyn LlmProvider>);
#[derive(Default)]
struct TextProvider {
    stream_calls: AtomicU64,
    requests: Option<Mutex<Vec<ChatRequest>>>,
}
struct NoopDreamMemoryStore;
struct MissingUserWorkspaceMemory;
struct TestSkillRootsResolver;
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
                talos_error::TalosError::new(
                    talos_error::ErrorCode::Conflict,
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
    ) -> AgentFuture<'_, AgentResult<Vec<talos_agent::SessionHistoryReadTurn>>> {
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

impl SkillRootsResolver for TestSkillRootsResolver {
    fn skill_roots(&self, kernel_config: &AgentKernelConfig) -> TalosResult<SkillRoots> {
        Ok(SkillRoots {
            roots: Vec::new(),
            state_path: Path::new(&kernel_config.workspace_dir).join("skills-state.json"),
            max_skill_md_bytes: kernel_config.skills.max_skill_md_bytes,
            max_available_summary_bytes: kernel_config.skills.max_available_summary_bytes,
        })
    }
}

#[tokio::test]
async fn kernel_provider_keeps_streaming_while_live_input_waits_for_a_safe_boundary() {
    let temp_dir = tempfile::tempdir().unwrap();
    let provider = provider(temp_dir.path());
    let identity = AgentTurnRef::new("session-1", "turn-1");
    let journal = Arc::new(
        talos_agent_store::WorkerExecutionStore::open(&temp_dir.path().join("execution.sqlite"))
            .await
            .unwrap(),
    );
    let harness =
        create_agent_harness("agent-1".to_string(), provider, journal, Default::default());
    let context = context(identity, temp_dir.path());
    let execution = harness
        .start(AgentRunParams {
            subagent_limit: None,
            command: None,
            automation_origin: None,
            delivery_input: None,
            context,
            input: user_message(),
            intent: talos_agent::AgentRunIntent::Start,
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
            command: None,
            agent_id: "agent-1".to_string(),
            identity: AgentTurnRef::new("session-1", "turn-1"),
            input: live_user_message(),
        })
        .await
        .unwrap();
    let (input_result, settlement, facts) = tokio::time::timeout(Duration::from_secs(5), async {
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
    let answer_position = messages.iter().rposition(|message| message.blocks.iter().any(|block| matches!(
        &block.content,
        AgentMessageBlockContent::AssistantText(text) if text.phase == AgentAssistantTextPhase::FinalAnswer
    ))).unwrap();
    assert!(
        answer_position > steer_position,
        "the response to live input must follow it in canonical history"
    );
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
        "agent-1".to_string(),
        provider_with_store(temp_dir.path(), artifact_store.clone()),
        Arc::new(
            talos_agent_store::WorkerExecutionStore::open(
                &temp_dir.path().join("execution.sqlite"),
            )
            .await
            .unwrap(),
        ),
        Default::default(),
    );
    harness
        .clear_session(
            AgentSessionContext {
                definition: None,
                agent_id: "agent-1".to_string(),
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

#[test]
fn kernel_provider_advertises_form_user_action_capability() {
    let temp_dir = tempfile::tempdir().unwrap();
    let provider = provider(temp_dir.path());
    assert!(provider
        .capabilities()
        .user_actions
        .contains(&talos_agent::AgentUserActionKind::Form));
}

#[test]
fn kernel_provider_rejects_capabilities_the_adapter_cannot_execute() {
    let temp_dir = tempfile::tempdir().unwrap();
    let mut params = provider_params(temp_dir.path(), Arc::new(FileKernelSessionArtifactStore));
    params.rich_input.push(AgentUserContentKind::Audio);

    let Err(error) = KernelAgentProvider::new(params) else {
        panic!("unsupported capability must be rejected");
    };

    assert_eq!(error.error_code(), talos_error::ErrorCode::InvalidRequest);
}

#[test]
fn effective_kernel_config_comes_from_the_current_agent_context() {
    let temp_dir = tempfile::tempdir().unwrap();
    let provider = provider(temp_dir.path());
    let mut context = context(AgentTurnRef::new("session-1", "turn-1"), temp_dir.path());
    let mut defaults = provider.base_kernel_config.read().unwrap().clone();
    defaults.tools.sandbox_policy.user_permission_mode =
        talos_config::ToolUserPermissionModeConfig::AskForApproval;
    provider.reload_kernel_config(defaults);
    assert_eq!(
        provider.default_permission_mode(),
        Some(UserPermissionMode::AskForApproval)
    );
    context.permission_mode = None;
    assert_eq!(
        provider
            .effective_kernel_config(&context)
            .tools
            .sandbox_policy
            .user_permission_mode,
        talos_config::ToolUserPermissionModeConfig::AskForApproval
    );
    context.permission_mode = Some(UserPermissionMode::FullAccess);
    let config = provider.effective_kernel_config(&context);

    assert_eq!(
        (
            config.workspace_dir,
            config.tools.sandbox_policy.user_permission_mode,
        ),
        (
            temp_dir.path().to_string_lossy().into_owned(),
            talos_config::ToolUserPermissionModeConfig::FullAccess,
        )
    );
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
        agent_id: "agent-1".to_string(),
        name: "Test Agent".to_string(),
        description: "Kernel Provider contract test".to_string(),
        llm_provider_router: Arc::new(StaticRouter(Arc::new(TextProvider::default()))),
        tool_registry: Arc::new(ToolRegistry::new()),
        kernel_config: AgentKernelConfig {
            workspace_dir: workspace_root.display().to_string(),
            ..AgentKernelConfig::default()
        },
        skill_roots_resolver: Arc::new(TestSkillRootsResolver),
        session_artifact_store,
        session_history_reader: Arc::new(EmptyHistory),
        memory_progress_store: Arc::new(MemoryProgress::default()),
        dream_memory_store: Arc::new(NoopDreamMemoryStore),
        user_workspace_memory_reader: Arc::new(MissingUserWorkspaceMemory),
        attachment_reader: Arc::new(UnexpectedAttachmentReader),
        rich_input: rich_input(),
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

fn rich_input() -> Vec<AgentUserContentKind> {
    vec![
        AgentUserContentKind::SkillSelection,
        AgentUserContentKind::File,
    ]
}

fn context(identity: AgentTurnRef, workspace_root: &Path) -> AgentContext {
    AgentContext {
        tree_identity: talos_types::SessionTreeIdentity::Primary,
        history_cursor: None,
        session: AgentSessionContext {
            definition: None,
            agent_id: "agent-1".to_string(),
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

#[tokio::test]
async fn real_harness_and_kernel_delivery_turn_cannot_activate_goal_from_text() {
    struct RecordingAutomationControl(Arc<AtomicU64>);
    impl talos_tools::AutomationControl for RecordingAutomationControl {
        fn execute(
            &self,
            _request: talos_types::AutomationModelRequest,
        ) -> talos_tools::AutomationControlFuture<'_> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                Err(talos_error::TalosError::new(
                    talos_error::ErrorCode::PermissionDenied,
                    "should never be called for delivery turns",
                ))
            })
        }
    }

    let temp_dir = tempfile::tempdir().unwrap();
    let llm = Arc::new(TextProvider {
        stream_calls: AtomicU64::new(1),
        requests: Some(Mutex::new(Vec::new())),
    });
    let automation_calls = Arc::new(AtomicU64::new(0));
    let tool_registry = Arc::new(ToolRegistry::new());
    tool_registry.set_automation_control(Arc::new(RecordingAutomationControl(
        automation_calls.clone(),
    )));
    let provider = KernelAgentProvider::new(KernelAgentProviderParams {
        agent_id: "agent-1".into(),
        name: "Agent".into(),
        description: "Test".into(),
        llm_provider_router: Arc::new(StaticRouter(llm.clone())),
        tool_registry,
        kernel_config: AgentKernelConfig {
            workspace_dir: temp_dir.path().display().to_string(),
            ..AgentKernelConfig::default()
        },
        skill_roots_resolver: Arc::new(TestSkillRootsResolver),
        session_artifact_store: Arc::new(FileKernelSessionArtifactStore),
        session_history_reader: Arc::new(EmptyHistory),
        memory_progress_store: Arc::new(MemoryProgress::default()),
        dream_memory_store: Arc::new(NoopDreamMemoryStore),
        user_workspace_memory_reader: Arc::new(MissingUserWorkspaceMemory),
        attachment_reader: Arc::new(UnexpectedAttachmentReader),
        rich_input: rich_input(),
    })
    .unwrap();
    let journal = Arc::new(
        talos_agent_store::WorkerExecutionStore::open(&temp_dir.path().join("worker.sqlite"))
            .await
            .unwrap(),
    );
    let harness = create_agent_harness(
        "agent-1".into(),
        provider,
        journal.clone(),
        Default::default(),
    );
    let seed_identity = AgentTurnRef::new("session-1", "turn-seed");
    let seed_exec = harness
        .start(AgentRunParams {
            subagent_limit: None,
            command: None,
            automation_origin: None,
            delivery_input: None,
            context: context(seed_identity.clone(), temp_dir.path()),
            input: AgentMessage {
                turn_id: seed_identity.turn_id.clone(),
                ..user_message()
            },
            intent: talos_agent::AgentRunIntent::Start,
        })
        .await
        .unwrap();
    seed_exec.admission.permit.consume().await.unwrap();
    assert!(matches!(
        seed_exec.settlement.recv().await.unwrap(),
        AgentRunSettlement::Finished { result: Ok(()), .. }
    ));
    llm.requests.as_ref().unwrap().lock().unwrap().clear();

    let receipt = journal
        .reserve_delivery(
            &talos_agent_store::WorkerDeliveryReservationRequest {
                requester: talos_agent_store::WorkerDeliveryRequester::Client {
                    user_id: "user-1".into(),
                    client_request_id: "provider-kernel-goal-req".into(),
                },
                target_session_id: "session-1".into(),
                input: talos_agent_store::WorkerDeliveryInput::Text {
                    text: "/goal Keep running until done".into(),
                },
                authorization_boundary: None,
            },
            talos_agent_store::WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();

    let seed_ctx = context(seed_identity.clone(), temp_dir.path());
    let talos_agent_store::WorkerDeliveryPreparationOutcome::Ready(prepared) = journal
        .prepare_delivery_admission(
            &receipt.delivery_id,
            "user-1",
            true,
            false,
            Ok(talos_agent_store::WorkerDeliveryPreparedContext {
                history_cursor: seed_ctx.history_cursor.clone(),
                project_id: seed_ctx.project_id.clone(),
                working_directory: seed_ctx.working_directory.clone(),
                environment: seed_ctx.environment.clone(),
                model: seed_ctx.model.clone(),
                model_selection: seed_ctx.model_selection.clone(),
                permission_mode: seed_ctx.permission_mode,
            }),
        )
        .await
        .unwrap()
    else {
        panic!("expected Ready from prepare_delivery_admission");
    };
    let identity = AgentTurnRef::new("session-1", &prepared.turn_id);
    let execution = harness
        .start(prepared.canonical_run_params())
        .await
        .unwrap();
    execution.admission.permit.consume().await.unwrap();
    let settlement = execution.settlement.recv().await.unwrap();
    assert!(matches!(
        settlement,
        AgentRunSettlement::Finished { result: Ok(()), .. }
    ));
    assert_eq!(automation_calls.load(Ordering::SeqCst), 0);
    {
        let recorded = llm.requests.as_ref().unwrap().lock().unwrap();
        assert_eq!(recorded.len(), 1);
        assert!(!recorded[0]
            .messages
            .iter()
            .any(|msg| msg.content.contains("[AutomationInvocation]")));
    }
    assert_eq!(
        journal
            .turn_delivery_input(&identity)
            .await
            .unwrap()
            .as_deref(),
        Some(receipt.delivery_id.as_str())
    );
}
