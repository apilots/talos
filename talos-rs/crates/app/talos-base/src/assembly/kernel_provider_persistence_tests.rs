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
    SubmitTurnInputRequest, TimelineEventPayload, WithdrawTurnInputOutcome,
    WithdrawTurnInputRequest,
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
    batch: [(&'static str, String); 3],
    requests: Mutex<Vec<ChatRequest>>,
    calls: AtomicU64,
}

#[derive(Default)]
struct GateTool {
    started: Notify,
    release: Notify,
    calls: AtomicU64,
    cancelled: AtomicBool,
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
            let mut events = Vec::new();
            for (index, (name, delta)) in self.batch.clone().into_iter().enumerate() {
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
        context: ToolContext,
    ) -> TalosResult<ToolOutputPayload> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.started.notify_one();
        let cancel = context.cancellation().unwrap();
        tokio::select! {
            () = self.release.notified() => {},
            () = cancel.requested() => self.cancelled.store(true, Ordering::SeqCst),
        }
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
    let journal = Arc::new(
        SqliteExecutionStore::open(&root.join("execution.sqlite"))
            .await
            .unwrap(),
    );
    service_with_journal(root, provider, storage, journal).await
}

async fn service_with_journal(
    root: &Path,
    provider: KernelAgentProvider,
    storage: Arc<talos_storage::SqliteStorage>,
    journal: Arc<SqliteExecutionStore>,
) -> TalosService {
    let config = test_config(root);
    let workspace = config.resolve_workspace("default", "user-1").unwrap();
    std::fs::create_dir_all(&workspace.root).unwrap();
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

fn completed_messages(
    events: &[talos_agent_api::AgentEvent],
) -> impl Iterator<Item = &talos_agent_api::AgentMessage> {
    events.iter().filter_map(|event| match &event.payload {
        AgentEventPayload::MessageCompleted(message) => Some(message),
        _ => None,
    })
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
                    // Wait for the full scripted batch so cancelling the second
                    // call exercises an already submitted third call.
                    let batch_visible = turn.messages.iter().flat_map(|m| &m.blocks).any(|b| {
                        matches!(&b.content, AgentMessageBlockContent::ToolCall(call) if call.call_id == "call-2")
                    });
                    if batch_visible && turn.active_turn.identity == *identity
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
            panic!("action {call_id} and its batch must become visible; events={events:#?}");
        }
    }
}

#[tokio::test]
async fn kernel_provider_keeps_streaming_while_live_input_waits_for_a_safe_boundary() {
    for keyed in [false, true] {
        check_streaming_input(keyed).await;
    }
}

async fn check_streaming_input(keyed: bool) {
    let temp_dir = tempfile::tempdir().unwrap();
    let stream_started = Arc::new(Notify::new());
    let stream_release = Arc::new(Notify::new());
    let llm = Arc::new(TextProvider {
        first_stream_started: Some(stream_started.clone()),
        requests: Some(Mutex::default()),
        first_stream_release: Some(stream_release.clone()),
        ..Default::default()
    });
    let provider = provider_with_llm(
        temp_dir.path(),
        llm.clone(),
        Arc::new(FileKernelSessionArtifactStore),
    );
    let service = test_service(temp_dir.path(), provider).await;
    let actor = Actor::regular("user-1");

    let started = service
        .start_turn(
            &actor,
            SessionSource::http(),
            StartTurnRequest {
                user_permission_mode: Some(UserPermissionMode::FullAccess),
                ..crate::assembly::runtime_tests::start_turn_request("session-1", "hello")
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

    let identity = AgentTurnRef::new("session-1", &started.turn_id);
    let submit = |text: &str| {
        service.submit_turn_input(
            &actor,
            SubmitTurnInputRequest {
                identity: identity.clone(),
                input: SubmitTurnInput::Message {
                    input: AgentUserInput {
                        content: vec![AgentUserContent::Text { text: text.into() }],
                    },
                },
                client_request_id: keyed.then(|| text.to_owned()),
            },
        )
    };
    let steer = submit("steer").await.unwrap();
    if keyed {
        let discard = submit("discard").await.unwrap();
        let receipt = service
            .withdraw_turn_input(
                &actor,
                WithdrawTurnInputRequest {
                    identity: identity.clone(),
                    message_id: discard.message_id,
                    client_request_id: "withdraw".into(),
                },
            )
            .await
            .unwrap();
        assert_eq!(receipt.outcome, WithdrawTurnInputOutcome::Withdrawn);
    }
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
    let steer_position = messages
        .iter()
        .position(|m| m.message_id == steer.message_id)
        .unwrap();
    let (answer_position, answer) = messages
        .iter()
        .enumerate()
        .rev()
        .find_map(|(pos, message)| {
            message
                .blocks
                .iter()
                .rev()
                .find_map(|block| match &block.content {
                    AgentMessageBlockContent::AssistantText(AgentAssistantText {
                        phase: AgentAssistantTextPhase::FinalAnswer,
                        text,
                    }) => Some((pos, text.as_str())),
                    _ => None,
                })
        })
        .unwrap();
    assert_eq!(answer, "provider answer");
    assert!(answer_position > steer_position);
    if keyed {
        let requests = llm.requests.as_ref().unwrap().lock().unwrap();
        assert_eq!(requests.len(), 2);
        let prompt: Vec<_> = requests[1]
            .messages
            .iter()
            .map(|m| m.content.as_str())
            .collect();
        assert!(prompt.ends_with(&[&"x".repeat(300), "steer"]));
        assert!(!prompt.contains(&"discard"));
        assert!(messages[..steer_position].iter().any(|m| m.blocks.iter().any(|b|
            matches!(&b.content, AgentMessageBlockContent::AssistantText(t) if t.text == "x".repeat(300)))));
    }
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

#[path = "kernel_provider_interaction_tests.rs"]
mod interaction_tests;
