use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use agent_protocol::{AttachmentReader, ResolvedAttachment, TurnFileScope};
use async_trait::async_trait;
use chrono::Utc;
use talos_agent::{
    AgentFuture, AgentHarnessBinding, AgentHarnessServices, AgentResult, AgentUserContentKind,
    SessionHistoryReadParams, SessionHistoryReadTurn, SessionHistoryReader,
};
use talos_agent_api::{
    AgentAssistantText, AgentAssistantTextPhase, AgentEventPayload, AgentMessageBlockContent,
    AgentPendingInput, AgentTurnRef, AgentUserContent, AgentUserInput, SubmitTurnInput,
    SubmitTurnInputRequest, TimelineEventPayload,
};
use talos_agent_kernel::{
    EventAuthor, ExecutionBranch, KernelMemoryProgressStore, KernelSessionArtifactStore,
    KernelTranscriptEvent, KernelTranscriptPayload,
};
use talos_agent_provider_kernel::{
    empty_skill_roots_resolver, FileKernelSessionArtifactStore, KernelAgentProvider,
    KernelAgentProviderParams,
};
use talos_auth::{AuthService, RequestIdentity, UserDto, UserRole, UserService, UserType};
use talos_config::{
    AgentKernelConfig, InMemoryLlmConfigStore, ModelInputKind, ProviderModelConfig, TalosPaths,
    WorkspaceDefinition,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_llm_provider::{
    Attachment, AttachmentUsage, ChatRequest, ChatResponse, ChatStream, LlmProvider,
    LlmProviderRouter, ModelBlockCompleted, ModelBlockDelta, ModelBlockStarted, ModelBlockStream,
    ModelBlockStreamEvent, ModelOutputPhase, ReasoningOutput, Role, Usage,
};
use talos_memory::{
    DreamMemoryDate, DreamMemoryDayRevision, DreamMemoryDaySnapshot, DreamMemoryFormationStore,
    DreamMemoryWriteRequest, MemoryProducer, MemoryScope, UserWorkspaceMemoryDocument,
    UserWorkspaceMemoryEntry, UserWorkspaceMemoryEntryQuery, UserWorkspaceMemoryProducer,
    UserWorkspaceMemoryReader, UserWorkspaceMemorySnapshot,
};
use talos_service::config::{
    ConfigReloadHook, ConfigReloadPlan, ConfigReloadTrigger, ConfigService,
};
use talos_service::{Actor, ExecutionCapabilities, NodeAccess, TalosService, TimelineEventService};
use talos_store::node::{NodeStore, SqliteNodeStore};
use talos_store::project::SqliteProjectStore;
use talos_store::session::SqliteSessionStore;
use talos_store::SqliteExecutionStore;
use talos_tools::{AskUserQuestionTool, Tool, ToolContext, ToolOutputPayload, ToolRegistry};
use talos_types::talos::SessionSource;
use talos_types::{
    AgentProviderKind, ModelRef, NodeStatus, QuestionAnswer, QuestionOption, QuestionParams,
    RecoverTimelineRequest, StartTurnRequest, TalosConfig, UserActionResponse, UserPermissionMode,
};
use tokio::sync::Notify;

const QUESTION_TOOL: &str = "AskUserQuestion";
const GATE_TOOL: &str = "echo_test";
const FOLLOW_UP: &str = "Review the attached note after answering.";
const PEER_ID: &str = "11111111-1111-4111-8111-111111111111";

struct StaticRouter(Arc<dyn LlmProvider>);

#[derive(Default)]
struct TextProvider {
    stream_calls: AtomicU64,
    requests: Option<Mutex<Vec<ChatRequest>>>,
    first_stream_started: Option<Arc<Notify>>,
    first_stream_release: Option<Arc<Notify>>,
}

struct ScriptedResumeLlm {
    use_form: bool,
    requests: Mutex<Vec<ChatRequest>>,
    calls: AtomicU64,
}

struct GateTool {
    started: Arc<Notify>,
    release: Arc<Notify>,
}

struct NoopDreamMemoryStore;
struct MissingUserWorkspaceMemory;
struct EmptyHistory;
struct TestAuth;

#[derive(Default)]
struct MemoryProgress {
    processed_until_event_seq: AtomicU64,
}

#[async_trait]
impl AuthService for TestAuth {
    async fn logout(&self, _actor: &RequestIdentity) -> TalosResult<()> {
        Ok(())
    }

    async fn verify_access_token(&self, token: &str) -> TalosResult<RequestIdentity> {
        Ok(RequestIdentity {
            user_id: token.to_string(),
            username: None,
            role: UserRole::User,
            user_type: UserType::Free,
            auth_disabled: false,
            access_token: Some(token.to_string()),
        })
    }
}

#[async_trait]
impl UserService for TestAuth {
    async fn get_current_user(&self, actor: &RequestIdentity) -> TalosResult<UserDto> {
        Ok(UserDto {
            user_id: actor.user_id.clone(),
            username: actor.user_id.clone(),
            email: None,
            role: actor.role,
            r#type: UserType::Free,
            disabled: false,
            created_at: 0,
            updated_at: 0,
        })
    }
}

#[async_trait]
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

#[async_trait]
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
        let (sender, receiver) = tokio::sync::mpsc::channel(8);
        let stream_call = self.stream_calls.fetch_add(1, Ordering::SeqCst);
        let started = self.first_stream_started.clone();
        let release = self.first_stream_release.clone();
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
            for i in 0..chunk_count {
                sender
                    .send(Ok(ModelBlockStreamEvent::BlockDelta {
                        model_item_id: "assistant_text".to_string(),
                        delta: ModelBlockDelta::AssistantText {
                            delta: chunk.to_string(),
                        },
                    }))
                    .await
                    .unwrap();
                if stream_call == 0 && i == 0 {
                    if let Some(started) = &started {
                        started.notify_one();
                    }
                    if let Some(release) = &release {
                        release.notified().await;
                    }
                }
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

#[async_trait]
impl LlmProvider for ScriptedResumeLlm {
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
        self.requests.lock().unwrap().push(request);
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        let (sender, receiver) = tokio::sync::mpsc::channel(32);
        let events = if call == 0 {
            let question_args = serde_json::to_string(&QuestionParams {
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
            })
            .unwrap();
            let last = if self.use_form {
                (
                    "AskUserForm",
                    serde_json::json!({
                        "title": "Review notes",
                        "fields": [{"name":"note","label":"Note","kind":{"type":"text"}}]
                    })
                    .to_string(),
                )
            } else {
                (QUESTION_TOOL, question_args.clone())
            };
            let mut events = Vec::new();
            for (index, (name, delta)) in [
                (GATE_TOOL, "{}".to_owned()),
                (QUESTION_TOOL, question_args),
                last,
            ]
            .into_iter()
            .enumerate()
            {
                let model_item_id = format!("tool_call_{index}");
                events.extend([
                    ModelBlockStreamEvent::BlockStarted(ModelBlockStarted::tool_call(
                        index,
                        Some(format!("call-{index}")),
                        Some(name.to_owned()),
                    )),
                    ModelBlockStreamEvent::BlockDelta {
                        model_item_id: model_item_id.clone(),
                        delta: ModelBlockDelta::ToolArguments { delta },
                    },
                    ModelBlockStreamEvent::BlockCompleted(ModelBlockCompleted { model_item_id }),
                ]);
            }
            events.push(ModelBlockStreamEvent::Done {
                finish_reason: Some("tool_calls".to_string()),
                usage: Some(Usage::default()),
            });
            events
        } else {
            vec![
                ModelBlockStreamEvent::BlockStarted(ModelBlockStarted::assistant_text(
                    None,
                    ModelOutputPhase::FinalAnswer,
                )),
                ModelBlockStreamEvent::BlockDelta {
                    model_item_id: "assistant_text".to_string(),
                    delta: ModelBlockDelta::AssistantText {
                        delta: "provider answer".to_string(),
                    },
                },
                ModelBlockStreamEvent::BlockCompleted(ModelBlockCompleted {
                    model_item_id: "assistant_text".to_string(),
                }),
                ModelBlockStreamEvent::Done {
                    finish_reason: Some("stop".to_string()),
                    usage: Some(Usage::default()),
                },
            ]
        };
        tokio::spawn(async move {
            for event in events {
                sender.send(Ok(event)).await.unwrap();
            }
        });
        Ok(ModelBlockStream::new(receiver))
    }
}

#[async_trait]
impl Tool for GateTool {
    fn behavior_flags(&self) -> talos_tools::spec::ToolBehaviorFlags {
        talos_tools::spec::ToolBehaviorFlags::read_only_parallel()
    }

    fn name(&self) -> &str {
        GATE_TOOL
    }

    fn description(&self) -> &str {
        "Pause until the test submits live follow-up input"
    }

    fn parameters_schema(&self) -> Option<serde_json::Value> {
        Some(serde_json::json!({ "type": "object" }))
    }

    async fn execute_payload(
        &self,
        _input: serde_json::Value,
        _context: ToolContext,
    ) -> TalosResult<ToolOutputPayload> {
        self.started.notify_one();
        self.release.notified().await;
        Ok(ToolOutputPayload::success_text("gate-released".to_string()))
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
                    MemoryProducer::User("user-1".to_string()),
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
            assert_eq!(file_ids.len(), 1);
            if file_ids[0] == "file-1" && !self.0.load(Ordering::Relaxed) {
                return Err(TalosError::new(
                    ErrorCode::ResourceNotFound,
                    "Test attachment is unavailable",
                ));
            }
            Ok(vec![ResolvedAttachment {
                file_id: file_ids[0].clone(),
                filename: "note.pdf".into(),
                media_type: "application/pdf".into(),
                size_bytes: 4,
                bytes: b"%PDF"[..].into(),
            }])
        })
    }
}

fn provider_with_llm(
    workspace_root: &Path,
    llm: Arc<dyn LlmProvider>,
    session_artifact_store: Arc<dyn KernelSessionArtifactStore>,
) -> KernelAgentProvider {
    KernelAgentProvider::new(provider_params_with_llm(
        workspace_root,
        llm,
        session_artifact_store,
    ))
    .unwrap()
}

fn provider_params_with_llm(
    workspace_root: &Path,
    llm: Arc<dyn LlmProvider>,
    session_artifact_store: Arc<dyn KernelSessionArtifactStore>,
) -> KernelAgentProviderParams {
    KernelAgentProviderParams {
        bound_agent_id: None,
        name: "Test Agent".to_string(),
        description: "Kernel Provider contract test".to_string(),
        llm_provider_router: Arc::new(StaticRouter(llm)),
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

fn test_config(root: &Path) -> TalosConfig {
    let mut config = TalosConfig::default()
        .with_runtime_paths(TalosPaths::from_home(root.to_path_buf()))
        .with_workspace_definition(WorkspaceDefinition::new("default", root));
    config.llm.provider = "anthropic".to_string();
    config.llm.model = "model".to_string();
    config.llm.anthropic.models.push(ProviderModelConfig {
        name: "Model".to_string(),
        context_window: 32_768,
        input: vec![ModelInputKind::File],
        ..ProviderModelConfig::new("model")
    });
    config
}

fn test_config_reload_hook(config: TalosConfig) -> ConfigReloadHook {
    let active = Arc::new(RwLock::new(config));
    Arc::new(move |trigger| {
        let mut next = active.read().unwrap().clone();
        match trigger {
            ConfigReloadTrigger::Llm(llm) => next.llm = *llm,
            ConfigReloadTrigger::WebSearch(web_search) => {
                next.agent.kernel.tools.web_search = *web_search;
            }
            ConfigReloadTrigger::AgentProviders(providers) => next.agent.providers = providers,
            ConfigReloadTrigger::Explicit => {}
        }
        let active = active.clone();
        Ok(ConfigReloadPlan::new(move || {
            *active.write().unwrap() = next;
        }))
    })
}

async fn test_service(root: &Path, provider: KernelAgentProvider) -> TalosService {
    let storage = talos_store::in_memory_storage_with_max_connections(5)
        .await
        .unwrap();
    open_service(root, provider, storage).await
}

async fn open_service(
    root: &Path,
    provider: KernelAgentProvider,
    storage: Arc<talos_storage::SqliteStorage>,
) -> TalosService {
    let config = test_config(root);
    let workspace = config.resolve_workspace("default", "user-1").unwrap();
    std::fs::create_dir_all(&workspace.root).unwrap();
    let journal = Arc::new(
        SqliteExecutionStore::open(&root.join("execution.sqlite"))
            .await
            .unwrap(),
    );
    let session_store = Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap());
    let project_store = Arc::new(SqliteProjectStore::new(storage.clone()).await.unwrap());
    let node_store = Arc::new(SqliteNodeStore::new(&storage));
    node_store
        .upsert_local(NodeStatus::Enabled, Utc::now().timestamp())
        .await
        .unwrap();
    let nodes = NodeAccess::local(node_store, Arc::new(agent_protocol::KeyedLocks::default()));
    let event_service = Arc::new(TimelineEventService::new());
    let config_service = ConfigService::new(
        Arc::new(InMemoryLlmConfigStore::new(config.llm.clone())),
        Arc::new(tokio::sync::RwLock::new(())),
        test_config_reload_hook(config.clone()),
    );
    let config_lock = Arc::new(RwLock::new(config.clone()));
    let worktrees = Arc::new(talos_service::workspace::WorktreeService::new(
        journal.clone(),
        root.to_path_buf(),
    ));
    let environment = Arc::new(
        talos_service::computer::Manager::new(config_lock.clone(), Some(root.to_path_buf()))
            .with_worktrees(worktrees.clone())
            .with_config_service(config_service),
    );
    let services = AgentHarnessServices {
        binding: Some(AgentHarnessBinding {
            definition: None,
            config: config_lock.clone(),
        }),
        ..Default::default()
    };
    let capabilities = ExecutionCapabilities::for_provider(
        AgentProviderKind::Kernel,
        None,
        provider,
        journal,
        services,
        environment,
        worktrees,
        config_lock,
        PEER_ID,
    );
    let auth = Arc::new(TestAuth);
    TalosService::with_execution_capabilities(
        nodes,
        session_store,
        project_store,
        event_service,
        config,
        auth.clone(),
        auth,
        capabilities,
    )
    .unwrap()
}

async fn recover_agent_events(
    service: &TalosService,
    actor: &Actor,
    session_id: &str,
) -> Vec<talos_agent_api::AgentEvent> {
    service
        .recover_timeline(
            actor,
            RecoverTimelineRequest {
                session_id: session_id.to_string(),
                after_event_id: None,
                replay_limit: Some(500),
            },
        )
        .await
        .unwrap()
        .replay
        .events
        .into_iter()
        .filter_map(|event| match event.event {
            TimelineEventPayload::Agent(agent_event) => Some(agent_event),
            _ => None,
        })
        .collect()
}

async fn wait_for_handoff(service: &TalosService, actor: &Actor, session_id: &str, turn_id: &str) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let active = service.get_active_turn(actor, session_id).await.unwrap();
            if active.active_turn.is_none()
                && talos_service::test_support::is_turn_handoff_ready(service, session_id, turn_id)
                    .await
                    .unwrap()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("turn {turn_id} did not complete handoff"));
}

async fn wait_for_action(
    service: &TalosService,
    actor: &Actor,
    identity: &AgentTurnRef,
    call_id: &str,
    live: bool,
) -> String {
    match tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let snapshot = service
                .get_active_turn(actor, &identity.session_id)
                .await
                .unwrap();
            if let Some(turn) = snapshot.active_turn {
                if let Some(AgentPendingInput::UserAction { action }) = turn.pending_input {
                    if turn.active_turn.identity == *identity
                        && action.call_id == call_id
                        && live
                            == (turn.active_turn.state == talos_agent_api::ActiveTurnState::Running)
                    {
                        return action.action_id;
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    {
        Ok(action_id) => action_id,
        Err(_) => {
            let events = recover_agent_events(service, actor, &identity.session_id).await;
            panic!("question action {call_id} must become visible; events={events:#?}");
        }
    }
}

#[tokio::test]
async fn kernel_provider_keeps_streaming_while_live_input_waits_for_a_safe_boundary() {
    let temp_dir = tempfile::tempdir().unwrap();
    let stream_started = Arc::new(Notify::new());
    let stream_release = Arc::new(Notify::new());
    let llm = Arc::new(TextProvider {
        first_stream_started: Some(stream_started.clone()),
        first_stream_release: Some(stream_release.clone()),
        ..Default::default()
    });
    let provider = provider_with_llm(
        temp_dir.path(),
        llm,
        Arc::new(FileKernelSessionArtifactStore),
    );
    let service = test_service(temp_dir.path(), provider).await;
    let actor = Actor::regular("user-1");

    let started = service
        .start_turn(
            &actor,
            SessionSource::http(),
            StartTurnRequest {
                provider_kind: Some(AgentProviderKind::Kernel),
                git_placement: None,
                node_id: None,
                session_id: "session-1".to_string(),
                input: AgentUserInput {
                    content: vec![AgentUserContent::Text {
                        text: "hello".to_string(),
                    }],
                },
                model_selection: None,
                user_permission_mode: Some(UserPermissionMode::FullAccess),
                project_id: None,
                current_directory: None,
                client_request_id: None,
            },
            None,
        )
        .await
        .unwrap();

    if tokio::time::timeout(Duration::from_secs(3), stream_started.notified())
        .await
        .is_err()
    {
        let events = recover_agent_events(&service, &actor, "session-1").await;
        panic!("Provider progress must start; events={events:#?}");
    }
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let events = recover_agent_events(&service, &actor, "session-1").await;
            if events
                .iter()
                .any(|event| matches!(event.payload, AgentEventPayload::MessageBlockDelta(_)))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("stream delta should be visible in timeline");

    let steer = service
        .submit_turn_input(
            &actor,
            SubmitTurnInputRequest {
                identity: AgentTurnRef::new("session-1", &started.turn_id),
                input: SubmitTurnInput::Message {
                    input: AgentUserInput {
                        content: vec![AgentUserContent::Text {
                            text: "steer".to_string(),
                        }],
                    },
                },
                client_request_id: None,
            },
        )
        .await
        .unwrap();
    stream_release.notify_one();

    wait_for_handoff(&service, &actor, "session-1", &started.turn_id).await;
    let facts = recover_agent_events(&service, &actor, "session-1").await;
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
        .position(|message| message.message_id == steer.message_id)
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
    let provider = provider_with_llm(
        temp_dir.path(),
        Arc::new(TextProvider::default()),
        artifact_store.clone(),
    );
    let service = test_service(temp_dir.path(), provider).await;
    let actor = Actor::regular("user-1");

    let started = service
        .start_turn(
            &actor,
            SessionSource::http(),
            StartTurnRequest {
                provider_kind: Some(AgentProviderKind::Kernel),
                git_placement: None,
                node_id: None,
                session_id: "session-1".to_string(),
                input: AgentUserInput {
                    content: vec![AgentUserContent::Text {
                        text: "hello".to_string(),
                    }],
                },
                model_selection: None,
                user_permission_mode: Some(UserPermissionMode::FullAccess),
                project_id: None,
                current_directory: None,
                client_request_id: None,
            },
            None,
        )
        .await
        .unwrap();
    wait_for_handoff(&service, &actor, "session-1", &started.turn_id).await;

    let workspace_root = test_config(temp_dir.path())
        .resolve_workspace("default", "user-1")
        .unwrap()
        .root;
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
        .append_transcript_event(&workspace_root, &transcript)
        .await
        .unwrap();
    assert!(!artifact_store
        .load_transcript_events(&workspace_root, "session-1", None, None)
        .await
        .unwrap()
        .is_empty());

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match service.clear_session(&actor, "session-1").await {
                Ok(_) => break,
                Err(error) if error.is_code(ErrorCode::ActiveTurnRunning) => {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(error) => panic!("clear_session failed unexpectedly: {error:?}"),
            }
        }
    })
    .await
    .expect("clear_session should succeed once turn cleanup finishes");

    assert_eq!(
        artifact_store
            .load_transcript_events(&workspace_root, "session-1", None, None)
            .await
            .unwrap(),
        Vec::new()
    );
}

#[tokio::test]
async fn persisted_input_reaches_model_after_both_questions() {
    exercise_resume(true, false, false).await;
}

#[tokio::test]
async fn reopened_host_keeps_the_initial_request_and_deferred_pdf_across_both_questions() {
    exercise_resume(true, true, false).await;
}

#[tokio::test]
async fn missing_attachment_fails_only_after_the_original_batch() {
    exercise_resume(false, false, false).await;
}

#[tokio::test]
async fn live_question_and_form_resolve_in_order_while_a_parallel_tool_is_running() {
    exercise_resume(true, false, true).await;
}

#[tokio::test]
async fn live_form_keeps_its_identity_through_drain_and_restart() {
    exercise_resume(true, true, true).await;
}

async fn exercise_resume(attachment_available: bool, reopen: bool, live: bool) {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    let store = Arc::new(FileKernelSessionArtifactStore);
    let reader = Arc::new(TestFileReader(AtomicBool::new(true)));
    let llm = Arc::new(ScriptedResumeLlm {
        use_form: live,
        requests: Mutex::new(Vec::new()),
        calls: AtomicU64::new(0),
    });
    let gate_started = Arc::new(Notify::new());
    let gate_release = Arc::new(Notify::new());

    let storage = talos_store::in_memory_storage_with_max_connections(5)
        .await
        .unwrap();
    let open = || {
        let mut params = provider_params_with_llm(root, llm.clone(), store.clone());
        params.attachment_reader = reader.clone();
        let registry = ToolRegistry::new();
        registry.register(Arc::new(GateTool {
            started: gate_started.clone(),
            release: gate_release.clone(),
        }));
        registry.register(Arc::new(AskUserQuestionTool));
        registry.register(Arc::new(talos_tools::AskUserFormTool));
        params.tool_registry = Arc::new(registry);
        let provider = KernelAgentProvider::new(params).unwrap();

        open_service(root, provider, storage.clone())
    };
    let mut service = open().await;
    let actor = Actor::regular("user-1");

    let started = service
        .start_turn(
            &actor,
            SessionSource::http(),
            StartTurnRequest {
                provider_kind: Some(AgentProviderKind::Kernel),
                git_placement: None,
                node_id: None,
                session_id: "session-1".to_string(),
                input: AgentUserInput {
                    content: vec![
                        AgentUserContent::Text {
                            text: "Keep the note private.".to_string(),
                        },
                        AgentUserContent::File {
                            file_id: "original".into(),
                        },
                    ],
                },
                model_selection: None,
                user_permission_mode: Some(UserPermissionMode::FullAccess),
                project_id: None,
                current_directory: None,
                client_request_id: None,
            },
            None,
        )
        .await
        .unwrap();

    if tokio::time::timeout(Duration::from_secs(3), gate_started.notified())
        .await
        .is_err()
    {
        let events = recover_agent_events(&service, &actor, "session-1").await;
        panic!("gate tool must execute; events={events:#?}");
    }
    let identity = AgentTurnRef::new("session-1", &started.turn_id);
    let mut steers = vec![vec![
        AgentUserContent::Text {
            text: FOLLOW_UP.into(),
        },
        AgentUserContent::File {
            file_id: "file-1".into(),
        },
    ]];
    if live {
        steers.push(vec![AgentUserContent::Text {
            text: "Keep the summary short.".into(),
        }]);
    }
    for content in steers {
        service
            .submit_turn_input(
                &actor,
                SubmitTurnInputRequest {
                    identity: identity.clone(),
                    input: SubmitTurnInput::Message {
                        input: AgentUserInput { content },
                    },
                    client_request_id: None,
                },
            )
            .await
            .unwrap();
    }
    if !live {
        gate_release.notify_one();
    }

    let action_1 = wait_for_action(&service, &actor, &identity, "call-1", live).await;
    reader.0.store(false, Ordering::Relaxed);
    let initial = llm.requests.lock().unwrap().pop().unwrap();
    if reopen && !live {
        drop(service);
        service = open().await;
    }

    let first_reply = SubmitTurnInputRequest {
        identity: identity.clone(),
        input: SubmitTurnInput::UserActionResponse {
            action_id: action_1,
            response: UserActionResponse::Question(QuestionAnswer::SelectedOption {
                option_id: "review".into(),
            }),
        },
        client_request_id: None,
    };
    let accepted = service
        .submit_turn_input(&actor, first_reply.clone())
        .await
        .unwrap();

    let action_2 = wait_for_action(&service, &actor, &identity, "call-2", live).await;
    assert!(llm.requests.lock().unwrap().is_empty());

    if live && !reopen {
        // The request has no client ID. Retry after the generated timestamp changes.
        tokio::time::sleep(Duration::from_secs(1)).await;
        let replay = service
            .submit_turn_input(&actor, first_reply)
            .await
            .unwrap();
        assert_eq!(accepted.message_id, replay.message_id);
    }
    if reopen && live {
        gate_release.notify_one();
        let durable = wait_for_action(&service, &actor, &identity, "call-2", false).await;
        assert_eq!(durable, action_2);
    }
    if reopen {
        drop(service);
        service = open().await;
    }
    reader.0.store(attachment_available, Ordering::Relaxed);
    service
        .submit_turn_input(
            &actor,
            SubmitTurnInputRequest {
                identity,
                input: SubmitTurnInput::UserActionResponse {
                    action_id: action_2,
                    response: if live {
                        UserActionResponse::Form(talos_types::UserFormResponse::Submitted {
                            values: [(
                                "note".to_owned(),
                                talos_types::UserFormValue::Text("review".to_owned()),
                            )]
                            .into(),
                        })
                    } else {
                        UserActionResponse::Question(QuestionAnswer::SelectedOption {
                            option_id: "review".into(),
                        })
                    },
                },
                client_request_id: None,
            },
        )
        .await
        .unwrap();

    if live && !reopen {
        gate_release.notify_one();
    }
    wait_for_handoff(&service, &actor, "session-1", &started.turn_id).await;
    let events = recover_agent_events(&service, &actor, "session-1").await;
    let mut resolved_calls: Vec<_> = events
        .iter()
        .filter_map(|event| match &event.payload {
            AgentEventPayload::MessageCompleted(message) => Some(&message.blocks),
            _ => None,
        })
        .flatten()
        .filter_map(|block| match &block.content {
            AgentMessageBlockContent::ToolResult(result) => Some(result.call_id.as_str()),
            _ => None,
        })
        .collect();
    if live {
        assert_eq!(resolved_calls.first(), Some(&"call-1"));
        resolved_calls.sort_unstable();
    }
    assert_eq!(resolved_calls, ["call-0", "call-1", "call-2"]);

    let requests = llm.requests.lock().unwrap();
    if !attachment_available {
        let failed = events
            .iter()
            .find_map(|event| match &event.payload {
                AgentEventPayload::TurnFailed(failed) => Some(failed.error.code),
                _ => None,
            })
            .expect("missing deferred attachment must fail the resumed turn");
        assert_eq!(
            failed,
            TalosError::new(ErrorCode::ResourceNotFound, "")
                .to_api_error()
                .code
        );
        assert!(requests.is_empty());
        return;
    }

    let [request] = requests.as_slice() else {
        panic!("expected one resumed model request")
    };
    let messages = &request.messages;
    assert_eq!(messages[..initial.messages.len()], initial.messages);
    assert_eq!(request.tools, initial.tools);
    let original = messages
        .iter()
        .find(|m| m.content == "Keep the note private.")
        .unwrap();
    let pdf = &original.attachments.as_ref().unwrap()[0];
    assert_eq!(pdf.file_id.as_deref(), Some("original"));
    assert_eq!(pdf.bytes.as_ref(), b"%PDF");
    let exchange = &messages[initial.messages.len()..];
    let calls = exchange[0].tool_calls.as_ref().unwrap();
    assert_eq!(
        calls
            .iter()
            .map(|call| call.id.as_str())
            .collect::<Vec<_>>(),
        resolved_calls
    );
    assert_eq!(
        exchange
            .iter()
            .filter_map(|m| m.tool_call_id.as_deref())
            .collect::<Vec<_>>(),
        resolved_calls
    );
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
    if live {
        assert_eq!(messages[last_result + 2].content, "Keep the summary short.");
    }
    let [attachment] = messages[last_result + 1].attachments.as_deref().unwrap() else {
        panic!("expected one resolved PDF");
    };
    assert_eq!(attachment.file_id.as_deref(), Some("file-1"));
    assert_eq!(attachment.bytes.as_ref(), b"%PDF");
}
