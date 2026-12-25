use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use agent_protocol::{
    AgentExecutionCommand, AgentExecutionSettlement, AgentHarness, AgentRunCheckpoint,
    AgentSessionContext,
};
use talos_agent::{AgentDefinition, AgentProvider, ProviderInstanceKey};
use talos_agent_api::{
    AgentEvent, AgentEventPayload, AgentMessage, AgentMessageBlock, AgentMessageBlockContent,
    AgentMessageBlockStatus, AgentMessageRole, AgentMessageStatus, AgentRunMetrics,
    AgentStopReason, AgentTurnCompleted, AgentTurnRef, AgentTurnStarted, AgentUserContent,
    AgentUserInput,
};
use talos_auth::{AuthService, RequestIdentity, UserDto, UserRole, UserService, UserType};
use talos_config::{Config, ExternalAgentLaunchConfig, TalosPaths};
use talos_error::{ErrorCode, TalosResult};
use talos_service::agents::{
    AgentDefinitions, AgentRuntime, InstanceHarnesses, ProviderBinder, ProviderRuntime,
    RuntimeAgentFactory,
};
use talos_service::config::ConfigReloadPlan;
use talos_service::plugins::PluginManagerService;
use talos_service::test_support::harness::{FakeMode, FakeProvider};
use talos_service::turns::{ExecutionHistory, ResourceBindings};
#[cfg(not(any(feature = "acp-provisioning", feature = "acp-antigravity")))]
use talos_service::workspace::WorktreeService;
#[cfg(not(any(feature = "acp-provisioning", feature = "acp-antigravity")))]
use talos_service::Actor;
use talos_service::{ExecutionCapabilities, NodeAccess, TalosService, TimelineEventService};
use talos_storage::SqliteStorage;
use talos_store::node::NodeStore;
use talos_store::project::SqliteProjectStore;
#[cfg(not(any(feature = "acp-provisioning", feature = "acp-antigravity")))]
use talos_store::session::SessionStore;
use talos_store::session::SqliteSessionStore;
use talos_store::SqliteExecutionStore;
use talos_types::{
    AgentProviderKind, AgentProviderUnavailableReason, StartTurnRequest, TalosConfig,
};

use crate::assembly::factory::{kernel_resource_resolver, KernelExecutionHistory};
#[cfg(not(any(feature = "acp-provisioning", feature = "acp-antigravity")))]
use crate::assembly::ExecutionManagement;
use crate::assembly::{ExecutionRuntime, ExecutionStartup, SessionResources};

pub(crate) async fn test_storage_with_migrations() -> Arc<SqliteStorage> {
    let storage = Arc::new(
        SqliteStorage::new_with_max_connections(":memory:", 1)
            .await
            .unwrap(),
    );
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite");
    talos_store::migration::run_migrations(storage.pool(), &dir)
        .await
        .unwrap();
    storage
}

pub(crate) struct UnusedFiles;

impl agent_protocol::AttachmentReader for UnusedFiles {
    fn read<'a>(
        &'a self,
        _: &'a agent_protocol::TurnFileScope,
        _: &'a [String],
    ) -> talos_agent::AgentFuture<'a, TalosResult<Vec<agent_protocol::ResolvedAttachment>>> {
        Box::pin(async { Ok(vec![]) })
    }
}

impl talos_tools::ToolImageStore for UnusedFiles {
    fn save<'a>(
        &'a self,
        _: &'a str,
        _: Vec<talos_llm_provider::Attachment>,
    ) -> talos_agent::AgentFuture<'a, TalosResult<Vec<talos_types::FileInfo>>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn read<'a>(
        &'a self,
        _: &'a str,
        _: &'a [String],
    ) -> talos_agent::AgentFuture<'a, TalosResult<Vec<talos_llm_provider::Attachment>>> {
        Box::pin(async { Ok(vec![]) })
    }
}

pub(crate) struct TestAuthService;

#[async_trait::async_trait]
impl AuthService for TestAuthService {
    async fn logout(&self, _actor: &RequestIdentity) -> TalosResult<()> {
        Ok(())
    }
    async fn verify_access_token(&self, token: &str) -> TalosResult<RequestIdentity> {
        Ok(RequestIdentity {
            user_id: token.into(),
            username: None,
            role: UserRole::User,
            user_type: UserType::Free,
            auth_disabled: false,
            access_token: Some(token.into()),
        })
    }
}

#[async_trait::async_trait]
impl UserService for TestAuthService {
    async fn get_current_user(&self, actor: &RequestIdentity) -> TalosResult<UserDto> {
        Ok(UserDto {
            user_id: actor.user_id.clone(),
            username: actor.user_id.clone(),
            email: Some(format!("{}@talos.local", actor.user_id)),
            role: actor.role,
            r#type: actor.user_type,
            disabled: false,
            created_at: 0,
            updated_at: 0,
        })
    }
}

pub(crate) fn start_turn_request(session_id: &str, text: &str) -> StartTurnRequest {
    StartTurnRequest {
        provider_kind: Some(AgentProviderKind::Kernel),
        git_placement: None,
        node_id: None,
        session_id: session_id.to_string(),
        input: AgentUserInput {
            content: vec![AgentUserContent::Text { text: text.into() }],
        },
        model_selection: None,
        user_permission_mode: None,
        project_id: None,
        current_directory: None,
        client_request_id: None,
    }
}

pub(crate) fn configured_test_config() -> TalosConfig {
    let mut config = TalosConfig::default();
    talos_service::test_support::config::configure_model(&mut config);
    config
}

pub(crate) async fn build_execution_runtime_with_path(
    home: &Path,
    path: Vec<PathBuf>,
) -> ExecutionRuntime {
    let mut config = Config::default().with_runtime_paths(TalosPaths::from_home(home.to_owned()));
    config.agent.kernel.tools.environment.path_prepend = path;
    config.apply_derived_paths();
    config.llm.anthropic.api_key = None;
    talos_service::test_support::config::configure_model(&mut config);
    let config = if config.source_path().exists() {
        config.reload().unwrap()
    } else {
        std::fs::create_dir_all(config.source_path().parent().unwrap()).unwrap();
        crate::tests::persist_fixture_config(&config);
        config
    };
    ExecutionRuntime::build(
        config,
        SessionResources {
            attachment_reader: Arc::new(UnusedFiles),
            tool_image_store: Arc::new(UnusedFiles),
            session_owner: None,
        },
    )
    .await
    .unwrap()
}

pub(crate) fn scope() -> AgentSessionContext {
    AgentSessionContext {
        definition: None,
        provider_kind: AgentProviderKind::Kernel,
        bound_agent_id: None,
        session_id: "session-1".into(),
        workspace: talos_config::EffectiveWorkspace {
            workspace_id: "default".into(),
            user_id: "alice".into(),
            root: PathBuf::from("/tmp/workspace"),
        },
    }
}

pub(crate) fn completed_message_events(
    identity: &AgentTurnRef,
    message: &AgentMessage,
    after_sequence: u64,
) -> Vec<AgentEvent> {
    let mut started = message.clone();
    started.status = AgentMessageStatus::InProgress;
    started.completed_at = None;
    started.blocks.clear();
    let mut payloads = vec![AgentEventPayload::MessageStarted(
        talos_agent_api::AgentMessageStarted { message: started },
    )];
    for block in &message.blocks {
        let mut started = block.clone();
        started.status = AgentMessageBlockStatus::Running;
        started.completed_at = None;
        payloads.extend([
            AgentEventPayload::MessageBlockStarted(talos_agent_api::AgentMessageBlockStarted {
                message_id: message.message_id.clone(),
                block: started,
            }),
            AgentEventPayload::MessageBlockCompleted(talos_agent_api::AgentMessageBlockCompleted {
                message_id: message.message_id.clone(),
                block: block.clone(),
            }),
        ]);
    }
    payloads.push(AgentEventPayload::MessageCompleted(message.clone()));
    payloads
        .into_iter()
        .enumerate()
        .map(|(index, payload)| AgentEvent {
            identity: identity.clone(),
            sequence: after_sequence + index as u64 + 1,
            occurred_at: message.created_at,
            payload,
        })
        .collect()
}

pub(crate) async fn admit_turn(
    store: &SqliteExecutionStore,
    scope: &AgentSessionContext,
    index: usize,
    bytes: usize,
    terminal: bool,
) {
    let turn_id = format!("turn-{index}");
    let identity = AgentTurnRef::new(&scope.session_id, &turn_id);
    let user = AgentMessage {
        message_id: format!("message-{index}"),
        turn_id: turn_id.clone(),
        role: AgentMessageRole::User,
        status: AgentMessageStatus::Completed,
        blocks: vec![AgentMessageBlock {
            block_id: format!("user-{index}"),
            status: AgentMessageBlockStatus::Completed,
            content: AgentMessageBlockContent::UserContent(AgentUserContent::Text {
                text: format!("input-{index}"),
            }),
            started_at: 1,
            completed_at: Some(1),
        }],
        created_at: 1,
        completed_at: Some(1),
    };
    let tool = AgentMessage {
        message_id: format!("tool-message-{index}"),
        turn_id: turn_id.clone(),
        role: AgentMessageRole::Tool,
        status: AgentMessageStatus::Completed,
        blocks: vec![AgentMessageBlock {
            block_id: format!("result-{index}"),
            status: AgentMessageBlockStatus::Completed,
            content: AgentMessageBlockContent::ToolResult(talos_agent_api::AgentToolResult {
                metrics: None,
                call_id: format!("call-{index}"),
                tool_name: "read_file".into(),
                is_error: false,
                content: vec![talos_types::TalosContentItem::Text {
                    text: "x".repeat(bytes),
                }],
            }),
            started_at: 1,
            completed_at: Some(1),
        }],
        created_at: 1,
        completed_at: Some(1),
    };
    let mut params = agent_protocol::AgentInputParams {
        session_input: None,
        command: None,
        provider_kind: scope.provider_kind,
        bound_agent_id: scope.bound_agent_id.clone(),
        identity: identity.clone(),
        input: user.clone(),
    };
    params.input.message_id = format!("input-{index}");
    let mut events = vec![AgentEvent {
        identity: identity.clone(),
        sequence: 1,
        occurred_at: 1,
        payload: AgentEventPayload::TurnStarted(AgentTurnStarted {}),
    }];
    events.extend(completed_message_events(&identity, &user, 1));
    let mut checkpoint = AgentRunCheckpoint {
        last_sequence: events.last().unwrap().sequence,
        messages: vec![user],
        metrics: AgentRunMetrics::default(),
    };
    store
        .admit(
            scope,
            &AgentExecutionCommand::Input {
                params: Box::new(params),
            },
            events,
            &checkpoint,
        )
        .await
        .unwrap();
    let mut tail = completed_message_events(&identity, &tool, checkpoint.last_sequence);
    checkpoint.messages.push(tool);
    checkpoint.last_sequence = tail.last().unwrap().sequence;
    let settlement = terminal.then(|| {
        checkpoint.last_sequence += 1;
        tail.push(AgentEvent {
            identity: identity.clone(),
            sequence: checkpoint.last_sequence,
            occurred_at: 1,
            payload: AgentEventPayload::TurnCompleted(AgentTurnCompleted {
                stop_reason: AgentStopReason::EndTurn,
            }),
        });
        AgentExecutionSettlement::Finished {
            missing_registration: None,
            memory_usage: vec![],
            metrics: checkpoint.metrics.clone(),
        }
    });
    store
        .append(scope, tail, &checkpoint, settlement)
        .await
        .unwrap();
}

pub(crate) async fn service_from_caps(
    storage: Arc<SqliteStorage>,
    config: &TalosConfig,
    caps: ExecutionCapabilities,
) -> (TalosService, Arc<SqliteSessionStore>) {
    let sessions = Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap());
    let projects = Arc::new(SqliteProjectStore::new(storage.clone()).await.unwrap());
    let nodes = Arc::new(talos_store::node::SqliteNodeStore::new(&storage));
    if nodes
        .get(talos_types::LOCAL_COMPUTER_ID)
        .await
        .unwrap()
        .is_none()
    {
        nodes
            .upsert_local(talos_types::NodeStatus::Enabled, 1)
            .await
            .unwrap();
    }
    let auth = Arc::new(TestAuthService);
    let svc = TalosService::with_execution_capabilities(
        NodeAccess::local(nodes, Default::default()),
        sessions.clone(),
        projects,
        Arc::new(TimelineEventService::new()),
        config.clone(),
        auth.clone(),
        auth,
        caps,
    );
    (svc, sessions)
}

pub(crate) fn init_git_worktrees(root: &Path, names: &[&str]) -> (PathBuf, Vec<PathBuf>) {
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .current_dir(&repo)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?} failed");
    };
    git(&["init", "--initial-branch=main", "--template="]);
    git(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.test",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "--allow-empty",
        "-m",
        "Initial",
    ]);
    let mut worktrees = Vec::new();
    for name in names {
        let path = root.join(name);
        git(&["worktree", "add", "--detach", path.to_str().unwrap()]);
        worktrees.push(path);
    }
    (repo, worktrees)
}

pub(crate) fn bind_provider_harness<P: AgentProvider + Clone>(
    provider_kind: AgentProviderKind,
    bound_agent_id: Option<&str>,
    provider: P,
    store: Arc<SqliteExecutionStore>,
    home: &Path,
) -> Arc<dyn AgentHarness> {
    struct SingleProviderFactory<P> {
        config: Arc<RwLock<Config>>,
        store: Arc<SqliteExecutionStore>,
        plugins: PluginManagerService,
        env: BTreeMap<String, String>,
        provider: P,
        target_agent_id: Option<String>,
    }
    impl<P: AgentProvider + Clone> RuntimeAgentFactory for SingleProviderFactory<P> {
        fn config(&self) -> &Arc<RwLock<Config>> {
            &self.config
        }
        fn execution_store(&self) -> &Arc<SqliteExecutionStore> {
            &self.store
        }
        fn plugin_manager(&self) -> &PluginManagerService {
            &self.plugins
        }
        fn provider_env(&self) -> &BTreeMap<String, String> {
            &self.env
        }
        fn launch_environment(&self, l: &ExternalAgentLaunchConfig) -> BTreeMap<String, String> {
            l.env.clone()
        }
        fn prepare(
            &self,
            def: AgentDefinition,
            _: &Config,
            binder: &mut ProviderBinder,
        ) -> TalosResult<AgentRuntime> {
            if self.target_agent_id.as_deref() == Some(def.id.as_str()) {
                binder.bind(self.provider.clone());
            }
            Ok(AgentRuntime::new(
                def,
                Arc::new(|_, _| Ok(ConfigReloadPlan::new(|| {}))),
            ))
        }
        fn prepare_provider(
            &self,
            kind: AgentProviderKind,
            _: &Config,
            binder: &mut ProviderBinder,
        ) -> TalosResult<ProviderRuntime> {
            binder.bind(self.provider.clone());
            Ok(ProviderRuntime::new(
                kind,
                Arc::new(|_| Ok(ConfigReloadPlan::new(|| {}))),
            ))
        }
        fn check_provider(
            &self,
            _: AgentProviderKind,
            _: &BTreeMap<String, String>,
        ) -> Option<AgentProviderUnavailableReason> {
            None
        }
    }
    let mut config = Config::default().with_runtime_paths(TalosPaths::from_home(home.to_owned()));
    talos_service::test_support::config::configure_model(&mut config);
    for ws in ["workspace-1", "ws-1", "ws-2"] {
        let dir = home.join(ws);
        for user in ["alice", "bob", "user-1"] {
            std::fs::create_dir_all(dir.join(user)).unwrap();
        }
        config
            .workspaces
            .definitions
            .push(talos_config::WorkspaceDefinition::new(ws, dir));
    }
    if let Some(id) = bound_agent_id {
        config
            .agent
            .agents
            .push(talos_config::AgentDefinitionConfig {
                id: id.into(),
                name: id.into(),
                enabled: true,
                ..Default::default()
            });
    }
    let plugins =
        PluginManagerService::with_manager(talos_plugin::PluginManager::with_state_store(
            config.agent.kernel.plugins.clone(),
            talos_plugin::PluginStateStore::new(home.join("plugins")),
        ));
    let harnesses = InstanceHarnesses::default();
    let factory = Arc::new(SingleProviderFactory {
        config: Arc::new(RwLock::new(config)),
        store,
        plugins,
        env: BTreeMap::new(),
        provider,
        target_agent_id: bound_agent_id.map(str::to_owned),
    });
    let _ = AgentDefinitions::new(factory, harnesses.clone()).unwrap();
    let key = ProviderInstanceKey::for_session(provider_kind, bound_agent_id);
    harnesses.harness(&key).unwrap()
}

#[tokio::test]
async fn kernel_resource_resolver_and_memory_progress_store_work_across_sources() {
    use talos_agent::{SessionHistoryReadParams, SessionHistoryWindow};

    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(
        SqliteExecutionStore::open(&directory.path().join("execution.sqlite"))
            .await
            .unwrap(),
    );
    let context = scope();
    admit_turn(&store, &context, 0, 16, true).await;
    let history = Arc::new(ExecutionHistory(store.clone()));
    let bindings = ResourceBindings::new(history.clone());
    bindings.set_local_resolver(|_| {
        Box::pin(async {
            Ok(SessionResources {
                attachment_reader: Arc::new(UnusedFiles),
                tool_image_store: Arc::new(UnusedFiles),
                session_owner: None,
            })
        })
    });
    let resolve = kernel_resource_resolver(
        bindings.clone(),
        Arc::new(KernelExecutionHistory((*history).clone())),
        Arc::new(talos_tools::ToolRegistry::default()),
    );
    let read = SessionHistoryReadParams {
        session_id: context.session_id.clone(),
        window: SessionHistoryWindow::Latest,
        limit: 10,
        message_limit: 64,
    };
    let embedded_guard = bindings
        .bind(talos_types::LOCAL_COMPUTER_ID, &context)
        .await
        .unwrap();
    let embedded = resolve(&context).unwrap();
    assert_eq!(
        embedded.session_history_reader.source_node_id().as_deref(),
        Some(talos_types::LOCAL_COMPUTER_ID)
    );
    let initial = embedded
        .session_history_reader
        .read(read.clone())
        .await
        .unwrap();
    assert_eq!(initial.len(), 1);
    let first_end = initial[0].turn.completed_event_seq as u64;
    embedded
        .memory_progress_store
        .advance_processed_until_event_seq(&context.session_id, 0, first_end)
        .await
        .unwrap();
    drop(embedded_guard);
    assert!(matches!(resolve(&context), Err(error) if error.is_code(ErrorCode::PermissionDenied)));

    let registered_guard = bindings.bind("registered-host", &context).await.unwrap();
    let registered = resolve(&context).unwrap();
    assert_eq!(
        registered
            .session_history_reader
            .source_node_id()
            .as_deref(),
        Some("registered-host")
    );
    assert_eq!(
        registered
            .memory_progress_store
            .processed_until_event_seq(&context.session_id)
            .await
            .unwrap(),
        first_end
    );
    admit_turn(&store, &context, 1, 24, true).await;
    let evolved = registered
        .session_history_reader
        .read(read.clone())
        .await
        .unwrap();
    assert_eq!(evolved.len(), 2);
    let second_end = evolved[1].turn.completed_event_seq as u64;
    registered
        .memory_progress_store
        .advance_processed_until_event_seq(&context.session_id, first_end, second_end)
        .await
        .unwrap();
    assert_eq!(
        embedded.session_history_reader.read(read).await.unwrap(),
        evolved
    );
    drop(registered_guard);
}

#[tokio::test]
async fn isolated_execution_runtime_wires_session_tool_without_callbacks() {
    use talos_tools::{ToolDispatchOutcome, ToolOutputPayload};
    let dir = tempfile::tempdir().unwrap();
    let mut config =
        Config::default().with_runtime_paths(TalosPaths::from_home(dir.path().to_owned()));
    talos_service::test_support::config::configure_model(&mut config);
    let runtime = ExecutionRuntime::build(
        config.clone(),
        SessionResources {
            attachment_reader: Arc::new(UnusedFiles),
            tool_image_store: Arc::new(UnusedFiles),
            session_owner: None,
        },
    )
    .await
    .unwrap();
    let mut s1 = scope();
    s1.session_id = "exec-s1".into();
    s1.workspace = config.resolve_workspace("default", "alice").unwrap();
    let mut run = talos_service::test_support::config::run_params(&config, s1.clone(), "msg-1");
    run.context.turn_id = "turn-1".into();
    run.input.turn_id = "turn-1".into();
    runtime
        .execution_store()
        .admit(
            &s1,
            &AgentExecutionCommand::Run {
                params: Box::new(run),
            },
            vec![AgentEvent {
                identity: AgentTurnRef::new("exec-s1", "turn-1"),
                sequence: 1,
                occurred_at: 10,
                payload: AgentEventPayload::TurnStarted(AgentTurnStarted {}),
            }],
            &AgentRunCheckpoint {
                last_sequence: 1,
                messages: vec![],
                metrics: AgentRunMetrics::default(),
            },
        )
        .await
        .unwrap();

    let registry = runtime.tool_registry();
    let ctx = registry
        .build_context("exec-s1", "alice", None)
        .with_turn_id("turn-1")
        .with_provider_kind(AgentProviderKind::Kernel);
    let invocation = registry
        .build_function_invocation("call-1", "session", serde_json::json!({"action": "list"}))
        .unwrap();
    let ToolDispatchOutcome::Executed {
        payload: ToolOutputPayload::Function { content, .. },
    } = registry
        .execute_invocation_with_context(invocation, ctx)
        .await
        .unwrap()
    else {
        panic!("expected completed session tool list");
    };
    let page: talos_types::SessionToolListResult = serde_json::from_str(&content).unwrap();
    assert_eq!(page.data.len(), 1);
    assert_eq!(page.data[0].session_id, "exec-s1");
    runtime.shutdown().await.unwrap();
}

#[cfg(not(any(feature = "acp-provisioning", feature = "acp-antigravity")))]
#[tokio::test]
async fn default_build_allows_kernel_and_fails_closed_for_external_provider_worktree_and_directory_changes(
) {
    use futures_util::StreamExt;
    use talos_types::{
        GitPlacement, GitWorktreeRequest, OptionalCurrentDirectoryPatch, SessionPatch,
        WorktreeCommand, WorktreeRequest,
    };

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let home = root.join("home");
    let (repo, mut wts) = init_git_worktrees(&root, &["wt-1", "wt-2"]);
    let (wt1, wt2) = (wts.remove(0), wts.remove(0));

    let mut config =
        configured_test_config().with_runtime_paths(TalosPaths::from_home(home.clone()));
    config.apply_derived_paths();
    let (actor, peer_id) = (Actor::regular("alice"), uuid::Uuid::new_v4().to_string());

    let rt = ExecutionRuntime::build(
        config.clone(),
        SessionResources {
            attachment_reader: Arc::new(UnusedFiles),
            tool_image_store: Arc::new(UnusedFiles),
            session_owner: None,
        },
    )
    .await
    .unwrap();
    let host = rt
        .start(talos_error::SessionOwnerKind::Server)
        .await
        .unwrap();
    let storage = Arc::new(
        SqliteStorage::new(config.talos_paths().sqlite_db.to_str().unwrap())
            .await
            .unwrap(),
    );
    let (service, sessions) = service_from_caps(
        storage.clone(),
        &config,
        rt.execution_capabilities(&host, &peer_id).unwrap(),
    )
    .await;
    service.set_session_owner(host.session_owner());

    let sel = talos_types::ModelSelection::without_reasoning(talos_types::ModelRef {
        provider: "anthropic".into(),
        id: "test-model".into(),
    });
    for (id, kind) in [
        ("kernel-s", AgentProviderKind::Kernel),
        ("codex-s", AgentProviderKind::Codex),
    ] {
        let mut rec = talos_store::test_support::test_session_record(id);
        (
            rec.user_id,
            rec.provider_kind,
            rec.conf.model_selection,
            rec.current_directory,
        ) = ("alice".into(), kind, Some(sel.clone()), Some(repo.clone()));
        sessions.insert_session_record(&rec).await.unwrap();
    }
    let dir_patch = |p: Option<&Path>| SessionPatch {
        current_directory: Some(p.map_or(OptionalCurrentDirectoryPatch::Clear, |x| {
            OptionalCurrentDirectoryPatch::Set { path: x.to_owned() }
        })),
        ..Default::default()
    };

    service
        .manage_git_worktree(
            &actor,
            GitWorktreeRequest::Rebind {
                session_id: "kernel-s".into(),
                checkout: wt1.clone(),
            },
        )
        .await
        .unwrap();
    service
        .manage_git_worktree(
            &actor,
            GitWorktreeRequest::Unbind {
                session_id: "kernel-s".into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        service
            .patch_session(&actor, "kernel-s", dir_patch(Some(&wt1)))
            .await
            .unwrap()
            .current_directory
            .as_ref(),
        Some(&wt1)
    );

    let mut codex_scope = scope();
    (
        codex_scope.session_id,
        codex_scope.provider_kind,
        codex_scope.bound_agent_id,
    ) = ("codex-s".into(), AgentProviderKind::Codex, None);
    admit_turn(&rt.execution_store(), &codex_scope, 0, 10, true).await;

    let assert_codex_fail_closed = |svc: TalosService, wt_svc: Arc<WorktreeService>| {
        let (actor, repo, wt1, wt2, sessions, home) = (
            actor.clone(),
            repo.clone(),
            wt1.clone(),
            wt2.clone(),
            sessions.clone(),
            home.clone(),
        );
        async move {
            let before_rec = sessions
                .get_session_record("codex-s")
                .await
                .unwrap()
                .unwrap();
            for req in [
                GitWorktreeRequest::Rebind {
                    session_id: "codex-s".into(),
                    checkout: wt1,
                },
                GitWorktreeRequest::Unbind {
                    session_id: "codex-s".into(),
                },
            ] {
                assert!(svc
                    .manage_git_worktree(&actor, req)
                    .await
                    .unwrap_err()
                    .is_code(ErrorCode::ServiceUnavailable));
            }
            let mut direct = wt_svc.execute(
                "alice".into(),
                WorktreeRequest {
                    session_id: "codex-s".into(),
                    operation_id: uuid::Uuid::new_v4().to_string(),
                    directory: Some(repo.clone()),
                    command: WorktreeCommand::Place {
                        placement: GitPlacement::CreateWorktree {
                            branch_name: Some("fail-closed".into()),
                            base_ref: None,
                        },
                    },
                    caller: None,
                    turn_text: Vec::new(),
                },
            );
            assert!(direct
                .next()
                .await
                .unwrap()
                .unwrap_err()
                .is_code(ErrorCode::ServiceUnavailable));
            assert!(svc
                .patch_session(&actor, "codex-s", dir_patch(Some(&wt2)))
                .await
                .unwrap_err()
                .is_code(ErrorCode::ServiceUnavailable));
            assert_eq!(
                sessions
                    .get_session_record("codex-s")
                    .await
                    .unwrap()
                    .unwrap(),
                before_rec
            );
            assert!(!home.join("worktrees").exists());
        }
    };

    assert_codex_fail_closed(service.clone(), rt.worktrees.clone()).await;
    host.shutdown().await.unwrap();
    rt.shutdown().await.unwrap();
    drop((service, host, rt));

    let mgmt = ExecutionManagement::open(&config, peer_id)
        .await
        .unwrap()
        .unwrap();
    let (mgmt_svc, _) =
        service_from_caps(storage.clone(), &config, mgmt.execution_capabilities()).await;
    assert_codex_fail_closed(mgmt_svc, mgmt.worktrees).await;
}

#[tokio::test]
async fn execution_runtime_stop_execution_and_shutdown_harnesses_handle_retired_instances() {
    use std::sync::atomic::Ordering;

    let home = tempfile::tempdir().unwrap();
    let config =
        configured_test_config().with_runtime_paths(TalosPaths::from_home(home.path().to_owned()));
    let execution = ExecutionRuntime::build(
        config,
        SessionResources {
            attachment_reader: Arc::new(UnusedFiles),
            tool_image_store: Arc::new(UnusedFiles),
            session_owner: None,
        },
    )
    .await
    .unwrap();

    let slow_p = FakeProvider::new(FakeMode::Release);
    let slow_h = bind_provider_harness(
        AgentProviderKind::Kernel,
        Some("retired-slow"),
        slow_p.clone(),
        execution.execution_store(),
        home.path(),
    );
    let mut ctx = scope();
    ctx.bound_agent_id = Some("retired-slow".into());
    ctx.session_id = "session-retired-slow".into();
    let mut params = talos_service::test_support::config::run_params(
        &execution.config().read().unwrap(),
        ctx,
        "m1",
    );
    params.context.turn_id = "turn-1".into();
    let exec = slow_h.start(params).await.unwrap();
    exec.admission.permit.consume().await.unwrap();
    slow_p.wait_started().await;
    execution.retire_harness_for_test(Some("retired-slow".into()), slow_h);
    execution
        .stop_execution(std::time::Duration::from_secs(5))
        .await
        .unwrap();
    assert!(execution
        .execution_store()
        .interrupted_executions()
        .await
        .unwrap()
        .is_empty());

    let failing_p = FakeProvider::new(FakeMode::Release);
    failing_p.shutdown_fails.store(true, Ordering::Release);
    let failing_h = bind_provider_harness(
        AgentProviderKind::Kernel,
        Some("retired-fail"),
        failing_p.clone(),
        execution.execution_store(),
        home.path(),
    );
    execution.retire_harness_for_test(Some("retired-fail".into()), failing_h);
    assert!(execution
        .shutdown_harnesses(std::time::Duration::from_secs(5))
        .await
        .unwrap_err()
        .is_code(ErrorCode::InternalError));
    assert_eq!(slow_p.shutdown_count.load(Ordering::SeqCst), 1);

    failing_p.shutdown_fails.store(false, Ordering::Release);
    execution.shutdown().await.unwrap();
}

#[tokio::test]
async fn failed_application_assembly_starts_zero_background_tasks() {
    let mut config = Config::default();
    let home = tempfile::tempdir().unwrap();
    config = config.with_runtime_paths(TalosPaths::from_home(home.path().to_owned()));
    config.apply_derived_paths();
    config.timezone = "Invalid/Timezone".into();
    config.gateway.auth = false;
    config.storage.connection_string = ":memory:".into();
    let err = crate::build_application_runtime_with_migration_dir(
        config.clone(),
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite"),
    )
    .await
    .err()
    .expect("invalid timezone must fail assembly");
    assert!(!err.to_string().is_empty());
    // No bash output cleanup or browser bootstrap artifacts should exist from failed assembly.
    assert!(!home.path().join("plugins/apilots-mcps").exists());
    // Startup lock and execution lock must also be released on failed assembly.
    let startup = ExecutionStartup::exclusive(&config).unwrap();
    drop(startup);
}

#[tokio::test]
async fn configure_ripgrep_environment_selects_packaged_or_native() {
    use crate::assembly::runtime::{
        configure_ripgrep_environment, sandbox_runtime_paths, select_ripgrep_mode, RipgrepMode,
        OFFICIAL_CONTAINER_PACKAGING,
    };
    use talos_tools::{register_core_local_tools, ToolEnvironment, ToolRegistry};
    use talos_tools_sandbox::{AbsolutePathBuf, ToolSandbox, ToolSandboxEnvironment};

    assert_eq!(
        select_ripgrep_mode(Some(std::ffi::OsStr::new("official-container"))),
        RipgrepMode::Packaged
    );
    assert_eq!(select_ripgrep_mode(None), RipgrepMode::Native);
    assert_eq!(
        select_ripgrep_mode(Some(std::ffi::OsStr::new("custom"))),
        RipgrepMode::Native
    );

    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let root = AbsolutePathBuf::new(workspace.path().canonicalize().unwrap()).unwrap();
    let sandbox_env = ToolSandboxEnvironment::local(vec![root], Vec::new()).unwrap();
    let base = ToolEnvironment::discover(&[], workspace.path()).await;
    for (packaging, expected_mode) in [
        (
            Some(std::ffi::OsStr::new(OFFICIAL_CONTAINER_PACKAGING)),
            RipgrepMode::Packaged,
        ),
        (None, RipgrepMode::Native),
    ] {
        assert_eq!(select_ripgrep_mode(packaging), expected_mode);
        let env = configure_ripgrep_environment(base.clone(), home.path(), None, packaging);
        let sandbox = ToolSandbox::with_runtime_paths(sandbox_runtime_paths(&Config::default()));
        let registry = ToolRegistry::new_with_sandbox(sandbox).with_tool_environment(env);
        register_core_local_tools(&registry);
        let kernel = talos_config::AgentKernelConfig {
            workspace_dir: workspace.path().to_string_lossy().into_owned(),
            ..Default::default()
        };
        let context = registry
            .build_context("s1", "u1", Some(Arc::new(kernel)))
            .with_turn_id("test-turn")
            .with_project_root(workspace.path().to_path_buf())
            .with_sandbox_environment(sandbox_env.clone());
        let invocation = registry
            .build_function_invocation(
                "call-rg",
                "Grep",
                serde_json::json!({ "pattern": "needle", "path": "." }),
            )
            .unwrap();
        let outcome = registry
            .execute_invocation_with_context(invocation, context)
            .await;
        if let Err(err) = outcome {
            let message = err.error().to_api_error().message;
            if expected_mode == RipgrepMode::Packaged {
                assert!(
                    message.contains("rebuild or replace the image"),
                    "{message}"
                );
                assert!(!message.contains("Install ripgrep"), "{message}");
            } else {
                assert!(message.contains("Install ripgrep"), "{message}");
                assert!(
                    !message.contains("rebuild or replace the image"),
                    "{message}"
                );
            }
        }
    }
}
