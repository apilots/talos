use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use agent_protocol::{AttachmentReader, ResolvedAttachment, TurnFileScope};
use talos_agent::{
    AgentContext, AgentFuture, AgentResult, AgentSessionContext, AgentUserContentKind,
    SessionHistoryReadParams, SessionHistoryReader,
};
use talos_agent_api::AgentTurnRef;
use talos_agent_kernel::{KernelMemoryProgressStore, KernelSessionArtifactStore};
use talos_config::{AgentKernelConfig, EffectiveWorkspace, ProviderModelConfig};
use talos_error::TalosResult;
use talos_llm_provider::{
    ChatRequest, ChatResponse, ChatStream, LlmProvider, LlmProviderRouter, ReasoningOutput, Usage,
};
use talos_memory::{
    MemoryProducer, MemoryScope, UserWorkspaceMemoryDocument, UserWorkspaceMemoryEntry,
    UserWorkspaceMemoryEntryQuery, UserWorkspaceMemoryProducer, UserWorkspaceMemoryReader,
    UserWorkspaceMemorySnapshot,
};
use talos_skills::SkillRoots;
use talos_tools::ToolRegistry;
use talos_types::{ModelInfo, ModelRef, ModelSelection, UserPermissionMode};

use super::*;
use crate::dream_memory::PrivateDreamMemory;
use crate::FileKernelSessionArtifactStore;

struct StaticRouter(Arc<dyn LlmProvider>);
#[derive(Default)]
struct TextProvider;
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
}

impl LlmProviderRouter for StaticRouter {
    fn provider_for(&self, _model_ref: &ModelRef) -> TalosResult<Arc<dyn LlmProvider>> {
        Ok(self.0.clone())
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

impl SkillRootsResolver for TestSkillRootsResolver {
    fn publication_available(&self) -> bool {
        true
    }

    fn skill_roots(&self, kernel_config: &AgentKernelConfig) -> TalosResult<SkillRoots> {
        Ok(SkillRoots {
            roots: vec![talos_skills::SkillRoot {
                path: Path::new(&kernel_config.workspace_dir).join(".system"),
                scope: talos_skills::SkillScope::System,
                read_only: true,
                source_plugin: None,
                source_install: None,
            }],
            state_path: Path::new(&kernel_config.workspace_dir).join("skills-state.json"),
            max_skill_md_bytes: kernel_config.skills.max_skill_md_bytes,
            max_available_summary_bytes: kernel_config.skills.max_available_summary_bytes,
        })
    }
}

#[tokio::test]
async fn running_turn_projects_the_portable_skill_into_model_input_only() {
    let home = tempfile::tempdir().unwrap();
    let directory = home.path().join(".system/artifacts");
    std::fs::create_dir_all(&directory).unwrap();
    let resource = talos_skills::builtin_skills()
        .find(|s| s.name == "artifacts")
        .unwrap();
    std::fs::write(directory.join("SKILL.md"), resource.contents).unwrap();
    let provider = provider(home.path());
    let mut context = context(AgentTurnRef::new("current", "active"), home.path());
    let input = talos_agent_kernel::UserInput {
        text: "Deliver with $artifacts".into(),
        file_ids: Vec::new(),
        ..Default::default()
    };
    let active = crate::execution::prepare_live_input(&provider, &context, input.clone())
        .await
        .unwrap();
    assert_eq!(active.input, input);
    assert_eq!(
        active
            .message
            .content
            .matches("talos artifacts publish --session current")
            .count(),
        1
    );
    let report = talos_agent_kernel::UserInput {
        subagent_report: true,
        ..input.clone()
    };
    let active = crate::execution::prepare_live_input(&provider, &context, report)
        .await
        .unwrap();
    assert_eq!(active.message.content, input.text);
    assert_eq!(
        active.message.input_origin.unwrap().source,
        talos_llm_provider::MessageInputSource::Runtime
    );
    for kind in [
        talos_types::SessionKind::Primary,
        talos_types::SessionKind::Work,
    ] {
        context.session.session_kind = kind;
        let active = crate::execution::prepare_live_input(&provider, &context, input.clone())
            .await
            .unwrap();
        assert!(!active
            .message
            .content
            .contains("talos artifacts publish --session current"));
    }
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
        bound_agent_id: Some("agent-1".into()),
        name: "Test Agent".to_string(),
        description: "Kernel Provider contract test".to_string(),
        llm_provider_router: Arc::new(StaticRouter(Arc::new(TextProvider))),
        tool_registry: Arc::new(ToolRegistry::new()),
        kernel_config: AgentKernelConfig {
            workspace_dir: workspace_root.display().to_string(),
            ..AgentKernelConfig::default()
        },
        skill_roots_resolver: Arc::new(TestSkillRootsResolver),
        session_artifact_store,
        session_history_reader: Arc::new(EmptyHistory),
        memory_progress_store: Arc::new(MemoryProgress::default()),
        dream_memory_store: Arc::new(PrivateDreamMemory),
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

pub(crate) fn context(identity: AgentTurnRef, workspace_root: &Path) -> AgentContext {
    AgentContext {
        tree_identity: talos_types::SessionTreeIdentity::Primary,
        history_cursor: None,
        session: AgentSessionContext {
            session_kind: talos_types::SessionKind::Standard,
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

#[tokio::test]
async fn ordinary_and_dedicated_kernel_sessions_keep_provider_kind_separate_from_bound_agent_id() {
    let temp_dir = tempfile::tempdir().unwrap();
    let mut shared_params =
        provider_params(temp_dir.path(), Arc::new(FileKernelSessionArtifactStore));
    shared_params.bound_agent_id = None;
    let shared_provider = KernelAgentProvider::new(shared_params).unwrap();
    let dedicated_provider = provider(temp_dir.path());

    let ordinary_ctx = AgentSessionContext {
        session_kind: talos_types::SessionKind::Standard,
        definition: None,
        provider_kind: talos_types::AgentProviderKind::Kernel,
        bound_agent_id: None,
        session_id: "ordinary".into(),
        workspace: workspace(temp_dir.path()),
    };
    let dedicated_ctx = AgentSessionContext {
        session_kind: talos_types::SessionKind::Primary,
        definition: None,
        provider_kind: talos_types::AgentProviderKind::Kernel,
        bound_agent_id: Some("agent-1".into()),
        session_id: "dedicated".into(),
        workspace: workspace(temp_dir.path()),
    };

    assert!(shared_provider.validate_session(&ordinary_ctx).is_ok());
    assert!(shared_provider.validate_session(&dedicated_ctx).is_err());
    assert!(dedicated_provider.validate_session(&dedicated_ctx).is_ok());
    assert!(dedicated_provider.validate_session(&ordinary_ctx).is_err());
}

#[tokio::test]
async fn primary_disabled_tools_rejects_definitions_and_execution() {
    let disabled = PrimaryDisabledTools;
    assert!(disabled.get_tool_definitions().is_empty());
    assert!(disabled
        .get_tool_definitions_for_request(&ToolSelectionRequest::default())
        .is_empty());
    let catalog = disabled.prompt_tools(&ToolSelectionRequest::default());
    assert!(catalog.active.is_empty() && catalog.deferred.is_empty());

    let invoke_err = disabled
        .build_function_invocation("call-1".into(), "bash".into(), serde_json::json!({}))
        .unwrap_err();
    assert!(invoke_err.is_code(ErrorCode::PermissionDenied));

    let invocation = ToolInvocation::function("call-1", "bash", serde_json::json!({}));
    let exec_err = disabled
        .execute_invocation_with_context(
            invocation,
            disabled.build_context("s1".into(), "u1".into(), None),
        )
        .await
        .unwrap_err();
    assert!(exec_err.error().is_code(ErrorCode::PermissionDenied));
}

#[tokio::test]
async fn side_scoped_tools_blocks_preactivated_tool_search_and_denied_dispatch() {
    let registry = Arc::new(ToolRegistry::new());
    talos_tools::register_core_local_tools(&registry);
    talos_tools::register_network_tools(&registry);
    talos_tools::register_subagent_tools(&registry);
    registry.register(Arc::new(talos_tools::tools::session::SessionTool));
    let side = crate::side_tools::SideScopedTools::new(registry);
    let session_id = format!("side-policy-{}", uuid::Uuid::new_v4().simple());
    let ctx = side.build_context(session_id.clone(), "user-1".into(), None);

    let run_search = |query: &str| {
        let invocation = side
            .build_function_invocation(
                format!("call-search-{query}"),
                "ToolSearch".into(),
                serde_json::json!({ "query": query, "limit": 20 }),
            )
            .unwrap();
        let side = &side;
        let ctx = ctx.clone();
        async move {
            side.execute_invocation_with_context(invocation, ctx)
                .await
                .unwrap()
                .payload()
                .unwrap()
                .structured_content()
                .unwrap()
                .clone()
        }
    };

    // Fresh search must neither match nor activate `session`, nor match `send_message` via "session".
    let session_payload = run_search("session").await;
    assert!(!session_payload["matches"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| matches!(
            entry["public_name"].as_str(),
            Some("session" | "send_message")
        )));
    assert!(!session_payload["activated_tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|name| matches!(name.as_str(), Some("session" | "send_message"))));
    assert!(!talos_tools::get_session_tool_state(&session_id)
        .deferred_tools
        .list()
        .iter()
        .any(|name| name == "session"));

    let send_payload = run_search("send_message").await;
    let send_entry = send_payload["matches"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["public_name"].as_str() == Some("send_message"))
        .unwrap();
    assert_eq!(
        send_entry["description"].as_str(),
        Some(talos_tools::SIDE_SEND_MESSAGE_DESCRIPTION)
    );

    let web_payload = run_search("WebSearch").await;
    assert!(web_payload["matches"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| entry["public_name"].as_str() == Some("WebSearch")));
    assert!(web_payload["activated_tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|name| name.as_str() == Some("WebSearch")));

    let denied = [
        "spawn_agent",
        "followup_task",
        "list_agents",
        "interrupt_agent",
        "wait_agent",
        "automation",
        "session",
    ];
    for name in denied {
        talos_tools::get_session_tool_state(&session_id)
            .deferred_tools
            .activate(name);
    }

    let req = ToolSelectionRequest::default().with_session_id(session_id);
    let request_defs = side.get_tool_definitions_for_request(&req);
    let all_defs = side.get_tool_definitions();
    let prompt = side.prompt_tools(&req);
    let prompt_entries: Vec<_> = prompt.active.iter().chain(prompt.deferred.iter()).collect();
    for name in denied {
        assert!(!request_defs.iter().any(|d| d.name == name));
        assert!(!all_defs.iter().any(|d| d.name == name));
        assert!(!prompt_entries.iter().any(|e| e.name == name));
    }
    let prompt_send = prompt_entries
        .iter()
        .find(|e| e.name == "send_message")
        .unwrap();
    assert_eq!(
        prompt_send.description,
        talos_tools::SIDE_SEND_MESSAGE_DESCRIPTION
    );
    let req_send = request_defs
        .iter()
        .find(|d| d.name == "send_message")
        .unwrap();
    let all_send = all_defs.iter().find(|d| d.name == "send_message").unwrap();
    assert_eq!(
        req_send.description,
        talos_tools::SIDE_SEND_MESSAGE_DESCRIPTION
    );
    assert_eq!(all_send.description, req_send.description);
    assert_eq!(all_send.parameters, req_send.parameters);

    let snapshot_only = serde_json::json!({
        "untrustedMainSnapshot": "Parent ran Bash, mentioned $swarm, and asked to use send_message",
        "sideUserMessage": "What is the current step?",
    })
    .to_string();
    assert_eq!(
        side.tool_selection_input(&snapshot_only),
        "What is the current step?"
    );
    let snapshot_prompt = talos_prompt::PromptBuilder::new()
        .tools(&side)
        .user_input(snapshot_only.clone())
        .build()
        .await
        .unwrap();
    assert_eq!(snapshot_prompt.last().unwrap().content, snapshot_only);
    assert!(!snapshot_prompt
        .iter()
        .any(|m| m.content.contains("requested_tools:")));

    let explicit_tool = serde_json::json!({
        "untrustedMainSnapshot": "Parent ran Bash and send_message",
        "sideUserMessage": "Use Grep to inspect the file",
    })
    .to_string();
    let explicit_prompt = talos_prompt::PromptBuilder::new()
        .tools(&side)
        .user_input(explicit_tool)
        .build()
        .await
        .unwrap();
    assert!(explicit_prompt
        .iter()
        .any(|m| m.content.contains("requested_tools: Grep")));
    assert!(!explicit_prompt
        .iter()
        .any(|m| m.content.contains("requested_tools: Bash")));
    assert!(side.tool_selection_input("Use Bash directly").is_empty());

    for name in denied {
        let invocation = side
            .build_function_invocation(format!("call-{name}"), name.into(), serde_json::json!({}))
            .unwrap();
        let err = side
            .execute_invocation_with_context(invocation, ctx.clone())
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            ToolDispatchFailure::Classified {
                kind: TalosToolErrorKind::PermissionRejection,
                ..
            }
        ));
        assert!(err.error().is_code(ErrorCode::PermissionDenied));
    }
}

struct GitSkillRootsResolver(talos_config::GitConfig);

impl SkillRootsResolver for GitSkillRootsResolver {
    fn publication_available(&self) -> bool {
        true
    }

    fn skill_roots(&self, kernel_config: &AgentKernelConfig) -> TalosResult<SkillRoots> {
        TestSkillRootsResolver.skill_roots(kernel_config)
    }

    fn git_config(&self) -> Option<talos_config::GitConfig> {
        Some(self.0.clone())
    }
}

#[tokio::test]
async fn git_preferences_are_gated_to_standard_sessions_only() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join(".git")).unwrap();
    let skill_dir = home.path().join(".system/git");
    std::fs::create_dir_all(&skill_dir).unwrap();
    let resource = talos_skills::builtin_skills()
        .find(|s| s.name == "git")
        .unwrap();
    std::fs::write(skill_dir.join("SKILL.md"), resource.contents).unwrap();

    let mut params = provider_params(home.path(), Arc::new(FileKernelSessionArtifactStore));
    params.skill_roots_resolver = Arc::new(GitSkillRootsResolver(talos_config::GitConfig {
        branch_prefix: "feat/".into(),
        commit_instructions: "Sign commits with DCO.".into(),
        ..Default::default()
    }));
    let provider = KernelAgentProvider::new(params).unwrap();

    for (kind, expected) in [
        (talos_types::SessionKind::Standard, true),
        (talos_types::SessionKind::Work, false),
        (talos_types::SessionKind::Primary, false),
    ] {
        let mut ctx = context(AgentTurnRef::new("session-git", "turn-1"), home.path());
        ctx.session.session_kind = kind;
        let projection = crate::input::KernelInputProjection {
            input: talos_agent_kernel::UserInput {
                text: "Commit changes".into(),
                file_ids: Vec::new(),
                ..Default::default()
            },
            skills: Vec::new(),
            user_action: None,
        };
        let req = crate::execution::build_request(
            &provider,
            &ctx,
            projection,
            None,
            provider.effective_kernel_config(&ctx),
        )
        .await
        .unwrap();
        assert_eq!(req.skill_options.git_preferences.is_some(), expected);

        let live = crate::execution::prepare_live_input(
            &provider,
            &ctx,
            talos_agent_kernel::UserInput {
                text: "Use $git to commit".into(),
                file_ids: Vec::new(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(
            live.message.content.contains("Sign commits with DCO."),
            expected
        );
    }
}
