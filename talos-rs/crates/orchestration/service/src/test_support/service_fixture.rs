pub(crate) use crate::agents::catalog as agent_catalog;
pub(crate) use crate::desktop::ViewerRoute;
pub(crate) use crate::sessions::CreateSessionRequest;
pub(crate) use crate::test_support::{run_test_migrations, start_turn_request};
pub(crate) use crate::{Actor, ServiceResult, TalosService, TimelineEventService};
pub(crate) use agent_protocol::{AgentContext, AgentSessionContext};
pub(crate) use async_trait::async_trait;
pub(crate) use bytes::Bytes;
pub(crate) use futures_util::stream;
pub(crate) use sha2::{Digest, Sha256};
pub(crate) use std::collections::BTreeMap;
pub(crate) use std::sync::{Arc, Mutex};
pub(crate) use std::time::Duration;
pub(crate) use talos_agent_api::{
    AgentContextCompaction, AgentContextCompactionDelta, AgentEvent as CanonicalAgentEvent,
    AgentEventPayload as CanonicalAgentEventPayload, AgentMessageBlockContent,
    AgentMessageBlockDeltaContent, AgentMessageBlockStatus, AgentMessageRole, AgentMessageStatus,
    AgentRunMetrics, AgentTurnCompleted, AgentTurnRef,
};
pub(crate) use talos_auth::{AuthService, RequestIdentity, UserDto, UserService};
pub(crate) use talos_error::{ErrorCode, TalosError, TalosResult};
pub(crate) use talos_storage::SqliteStorage;
pub(crate) use talos_store::file::SqliteFileStore;
pub(crate) use talos_store::project::SqliteProjectStore;
pub(crate) use talos_store::session::{SessionStore, SqliteSessionStore};
pub(crate) use talos_types::talos::{
    ContextCompactionOutcome, ContextCompactionStage, ContextCompactionTrigger, SessionSource,
    TokenUsage,
};
pub(crate) use talos_types::{
    BrowserInputMode, DesktopOpenRequest, DesktopStreamBinding, MessageQueueStartRequest,
    SessionInfo, SessionListRequest, SessionPatch, TalosConfig,
};

#[derive(Clone)]
pub(crate) enum TestAgentExecutionMode {
    CompleteWithEvidence(
        Arc<Mutex<Vec<talos_agent_api::AgentMessage>>>,
        Arc<std::sync::atomic::AtomicUsize>,
    ),
    Accepted,
    LostAcceptedConfirmation,
    AdmissionBlocked {
        reached: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
    },
    ExecutionFailed,
    Compaction {
        usage: TokenUsage,
        error: Option<TalosError>,
    },
    ExecutionStateBlocked,
    ExecutionStateUnavailable,
    ExecutionStateActive,
    ExecutionClearBlocked,
    ClearFailsOnSecondCall(Arc<std::sync::atomic::AtomicUsize>),
}

#[derive(Clone)]
pub(crate) struct TestAgentExecution {
    pub(crate) mode: TestAgentExecutionMode,
}

impl TestAgentExecution {
    pub(crate) fn fixture(mode: TestAgentExecutionMode) -> Arc<Self> {
        Arc::new(Self { mode })
    }
}

static TEST_AGENT_CAPABILITIES: std::sync::LazyLock<agent_protocol::AgentCapabilities> =
    std::sync::LazyLock::new(|| agent_protocol::AgentCapabilities {
        rich_input: vec![
            agent_protocol::AgentUserContentKind::File,
            agent_protocol::AgentUserContentKind::SkillSelection,
        ],
        dynamic_input: true,
        user_actions: Vec::new(),
        durable_continuation: true,
        context_compaction: true,
        native_sessions: false,
        dream_memory: false,
    });

pub(crate) struct TestAgentSession {
    execution: TestAgentExecution,
}

impl talos_agent::AgentProvider for TestAgentExecution {
    type Session = TestAgentSession;

    fn capabilities(&self) -> &agent_protocol::AgentCapabilities {
        &TEST_AGENT_CAPABILITIES
    }

    async fn session(
        &self,
        _context: AgentSessionContext,
        _control: talos_agent::AgentOperationControl,
    ) -> TalosResult<Self::Session> {
        Ok(TestAgentSession {
            execution: self.clone(),
        })
    }

    async fn shutdown(&self, _control: talos_agent::AgentOperationControl) -> TalosResult<()> {
        Ok(())
    }
}

impl talos_agent::AgentSession for TestAgentSession {
    async fn turn(
        &self,
        mut turn: talos_agent::SessionTurnParams,
    ) -> TalosResult<talos_agent::SessionTurnResult> {
        if let TestAgentExecutionMode::AdmissionBlocked { reached, release } = &self.execution.mode
        {
            reached.notify_one();
            release.notified().await;
        }
        if let TestAgentExecutionMode::CompleteWithEvidence(inputs, _) = &self.execution.mode {
            let index = {
                let mut inputs = inputs.lock().unwrap();
                inputs.push(turn.initial_input.clone());
                inputs.len()
            };
            let message = turn.events.start_message(AgentMessageRole::Agent).await?;
            let block = turn
                .events
                .start_block(
                    &message,
                    AgentMessageBlockContent::AssistantText(talos_agent_api::AgentAssistantText {
                        text: serde_json::json!({"completed":true,"evidence":format!("Evidence {index}")}).to_string(),
                        phase: talos_agent_api::AgentAssistantTextPhase::FinalAnswer,
                    }),
                )
                .await?;
            turn.events
                .complete_block(&block, AgentMessageBlockStatus::Completed)
                .await?;
            turn.events
                .complete_message(&message, AgentMessageStatus::Completed)
                .await?;
            return Ok(talos_agent::SessionTurnResult::Completed {
                stop_reason: talos_agent_api::AgentStopReason::EndTurn,
            });
        }
        if matches!(self.execution.mode, TestAgentExecutionMode::ExecutionFailed) {
            return Err(TalosError::internal("injected Agent execution failure"));
        }
        let cancellation = turn.control.cancellation();
        loop {
            tokio::select! {
                _ = cancellation.requested() => return Ok(talos_agent::SessionTurnResult::Completed { stop_reason: talos_agent_api::AgentStopReason::EndTurn }),
                delivery = turn.input.receive() => match delivery {
                    Some(delivery) => delivery.accept(),
                    None => return std::future::pending().await,
                }
            }
        }
    }

    async fn compact(
        &self,
        params: talos_agent::SessionCompactionParams,
    ) -> TalosResult<talos_agent::SessionCompactionResult> {
        if let TestAgentExecutionMode::AdmissionBlocked { reached, release } = &self.execution.mode
        {
            reached.notify_one();
            release.notified().await;
        }
        let message = params
            .events
            .start_message(AgentMessageRole::System)
            .await?;
        let block = params
            .events
            .start_block(
                &message,
                AgentMessageBlockContent::ContextCompaction(AgentContextCompaction {
                    trigger: ContextCompactionTrigger::UserRequested,
                    stage: ContextCompactionStage::Preparing,
                    outcome: None,
                    metrics: None,
                    message: None,
                }),
            )
            .await?;
        params
            .events
            .append_block_delta(
                &block,
                AgentMessageBlockDeltaContent::ContextCompaction(AgentContextCompactionDelta {
                    stage: Some(ContextCompactionStage::Completed),
                    outcome: Some(ContextCompactionOutcome::Applied),
                    metrics: Some(Default::default()),
                    message: Some("Context compacted".to_string()),
                }),
            )
            .await?;
        params
            .events
            .complete_block(&block, AgentMessageBlockStatus::Completed)
            .await?;
        params
            .events
            .complete_message(&message, AgentMessageStatus::Completed)
            .await?;
        match &self.execution.mode {
            TestAgentExecutionMode::Compaction { usage, error } => {
                if let Some(error) = error {
                    return Err(error.clone());
                }
                Ok(talos_agent::SessionCompactionResult {
                    usage: usage.clone(),
                })
            }
            _ => Ok(talos_agent::SessionCompactionResult {
                usage: TokenUsage::default(),
            }),
        }
    }

    async fn clear(&self, _control: talos_agent::AgentOperationControl) -> TalosResult<()> {
        match &self.execution.mode {
            TestAgentExecutionMode::ExecutionClearBlocked => std::future::pending().await,
            TestAgentExecutionMode::ClearFailsOnSecondCall(calls)
                if calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1 =>
            {
                Err(TalosError::new(
                    talos_error::ErrorCode::ServiceUnavailable,
                    "injected Provider clear failure",
                ))
            }
            _ => Ok(()),
        }
    }

    async fn close(&self, _control: talos_agent::AgentOperationControl) -> TalosResult<()> {
        if let TestAgentExecutionMode::CompleteWithEvidence(_, closed) = &self.execution.mode {
            closed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        Ok(())
    }
}

impl TalosService {
    pub(crate) async fn create_http_session(
        &self,
        actor: &Actor,
        session_id: &str,
    ) -> ServiceResult<SessionInfo> {
        self.create_session(
            actor,
            create_session_params(session_id, request_source(), None),
        )
        .await
    }

    pub(crate) async fn create_session(
        &self,
        actor: &Actor,
        params: CreateSessionRequest,
    ) -> ServiceResult<SessionInfo> {
        let record = self.create_session_record(actor, params).await?;
        self.sessions.session_info(&record).await
    }
}

pub(crate) struct TestAuthService;

pub(crate) fn configured_test_config() -> TalosConfig {
    let mut config = TalosConfig::default();
    config.llm.anthropic.models = vec![talos_config::ProviderModelConfig {
        name: "Default test model".to_string(),
        context_window: 32_768,
        ..talos_config::ProviderModelConfig::new(config.llm.model.clone())
    }];
    config
}

pub(crate) fn configured_test_config_with_turn_model() -> TalosConfig {
    let mut config = configured_test_config();
    config
        .llm
        .anthropic
        .models
        .push(talos_config::ProviderModelConfig {
            name: "Turn Model".to_string(),
            context_window: 128_000,
            reasoning: true,
            reasoning_effort: talos_config::ReasoningEffort::Medium,
            speed: talos_config::ModelSpeed::Standard,
            input: vec![talos_config::ModelInputKind::Text],
            ..talos_config::ProviderModelConfig::new("turn-model".to_string())
        });
    config
}

#[async_trait]
impl AuthService for TestAuthService {
    async fn logout(&self, _actor: &RequestIdentity) -> TalosResult<()> {
        Ok(())
    }

    async fn verify_access_token(&self, token: &str) -> TalosResult<RequestIdentity> {
        Ok(RequestIdentity {
            user_id: token.to_string(),
            username: None,
            role: talos_auth::UserRole::User,
            user_type: Default::default(),
            auth_disabled: false,
            access_token: Some(token.to_string()),
        })
    }
}

#[async_trait]
impl UserService for TestAuthService {
    async fn get_current_user(&self, actor: &RequestIdentity) -> TalosResult<UserDto> {
        Ok(UserDto {
            user_id: actor.user_id.clone(),
            username: actor
                .username
                .clone()
                .unwrap_or_else(|| actor.user_id.clone()),
            email: None,
            role: actor.role,
            r#type: talos_auth::UserType::Free,
            disabled: false,
            created_at: 0,
            updated_at: 0,
        })
    }
}

pub(crate) async fn test_application(
    agent_execution: Arc<TestAgentExecution>,
    config: TalosConfig,
) -> (TalosService, Arc<SqliteSessionStore>) {
    test_application_with_environment(agent_execution, config, None).await
}

pub(crate) async fn mark_private_member(store: &talos_store::SqliteExecutionStore, id: &str) {
    sqlx::query(
        "INSERT INTO swarm_private_roots(session_id,task_id,assignment_id) VALUES (?, 'task', ?)",
    )
    .bind(id)
    .bind(id)
    .execute(talos_store::test_fixtures::pool(store))
    .await
    .unwrap();
}

pub(crate) async fn test_application_mode(
    mode: TestAgentExecutionMode,
) -> (TalosService, Arc<SqliteSessionStore>) {
    test_application(TestAgentExecution::fixture(mode), configured_test_config()).await
}

pub(crate) async fn test_application_with_environment(
    agent_execution: Arc<TestAgentExecution>,
    config: TalosConfig,
    environment: Option<Arc<dyn agent_protocol::NodeEnvironment>>,
) -> (TalosService, Arc<SqliteSessionStore>) {
    let storage = Arc::new(
        SqliteStorage::new_with_max_connections(":memory:", 1)
            .await
            .unwrap(),
    );
    test_application_with_storage(agent_execution, config, environment, storage).await
}

pub(crate) async fn test_application_with_storage(
    agent_execution: Arc<TestAgentExecution>,
    config: TalosConfig,
    environment: Option<Arc<dyn agent_protocol::NodeEnvironment>>,
    storage: Arc<SqliteStorage>,
) -> (TalosService, Arc<SqliteSessionStore>) {
    let (service, store, _) = test_application_with_execution_storage(
        agent_execution,
        config,
        environment,
        storage,
        None,
    )
    .await;
    (service, store)
}

pub(crate) async fn test_application_with_execution(
    agent_execution: Arc<TestAgentExecution>,
    config: TalosConfig,
) -> (
    TalosService,
    Arc<SqliteSessionStore>,
    Arc<talos_store::SqliteExecutionStore>,
) {
    let storage = Arc::new(
        SqliteStorage::new_with_max_connections(":memory:", 1)
            .await
            .unwrap(),
    );
    test_application_with_execution_storage(agent_execution, config, None, storage, None).await
}

pub(crate) async fn test_application_with_execution_storage(
    agent_execution: Arc<TestAgentExecution>,
    config: TalosConfig,
    environment: Option<Arc<dyn agent_protocol::NodeEnvironment>>,
    storage: Arc<SqliteStorage>,
    delivery_fault: Option<Arc<Mutex<crate::test_support::runtime::AdmissionFault>>>,
) -> (
    TalosService,
    Arc<SqliteSessionStore>,
    Arc<talos_store::SqliteExecutionStore>,
) {
    run_test_migrations(storage.pool()).await;
    let store = Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap());
    let node_store = Arc::new(talos_store::node::SqliteNodeStore::new(&storage));
    {
        use talos_store::node::NodeStore;
        if node_store
            .get(talos_types::LOCAL_COMPUTER_ID)
            .await
            .unwrap()
            .is_none()
        {
            node_store
                .upsert_local(talos_types::NodeStatus::Enabled, 1)
                .await
                .unwrap();
        }
    }
    let nodes = crate::NodeAccess::local(node_store, Default::default());
    let project_store = Arc::new(SqliteProjectStore::new(storage.clone()).await.unwrap());
    let event_service = Arc::new(TimelineEventService::new(store.clone()));
    let auth = Arc::new(TestAuthService);
    let auth_service: Arc<dyn AuthService> = auth.clone();
    let user_service: Arc<dyn UserService> = auth;
    let lose_confirmation = matches!(
        agent_execution.mode,
        TestAgentExecutionMode::LostAcceptedConfirmation
    );
    let queue = crate::turns::SessionMessageQueueService::new(
        config.agent.message_queue.max_messages_per_session,
    )
    .unwrap();
    let fault_mode = agent_execution.mode.clone();
    let (mut capabilities, journal, base_faults) =
        crate::test_support::runtime::execution_capabilities_with_provider(
            storage.pool().clone(),
            agent_execution.as_ref().clone(),
            delivery_fault.unwrap_or_else(|| {
                Arc::new(Mutex::new(if lose_confirmation {
                    crate::test_support::runtime::AdmissionFault::AfterCommit
                } else {
                    crate::test_support::runtime::AdmissionFault::None
                }))
            }),
            queue.clone(),
            config.clone(),
            environment.clone(),
            None,
            None,
        )
        .await;
    if matches!(
        fault_mode,
        TestAgentExecutionMode::ExecutionStateBlocked
            | TestAgentExecutionMode::ExecutionStateUnavailable
            | TestAgentExecutionMode::ExecutionStateActive
    ) {
        let mut faults = crate::test_support::runtime::TestExecutionFaults {
            admission_fault: base_faults.admission_fault.clone(),
            queue_delivery: base_faults.queue_delivery.clone(),
            before_gate_release: base_faults.before_gate_release.clone(),
            _directory: base_faults._directory.clone(),
            ..Default::default()
        };
        faults.read_state_fault = Some(Arc::new(move |session: &AgentSessionContext| {
            let mode = fault_mode.clone();
            let session_id = session.session_id.clone();
            Box::pin(async move {
                match mode {
                    TestAgentExecutionMode::ExecutionStateBlocked => std::future::pending().await,
                    TestAgentExecutionMode::ExecutionStateUnavailable => Err(TalosError::new(
                        talos_error::ErrorCode::ServiceUnavailable,
                        "injected execution transport failure",
                    )),
                    TestAgentExecutionMode::ExecutionStateActive => {
                        Ok(Some(agent_protocol::SessionExecutionState {
                            history_cursor: Default::default(),
                            active_turn: Some(AgentTurnRef::new(session_id, "remote-running")),
                            coordinator_id: Some("remote-peer".into()),
                            handoff_ready: false,
                        }))
                    }
                    _ => unreachable!(),
                }
            })
        }));
        capabilities.test_fixture_mut().test_faults = Some(Arc::new(faults));
    }
    if environment.is_none() {
        let file_operator = opendal::Operator::new(opendal::services::Memory::default())
            .unwrap()
            .finish();
        let files = Arc::new(
            crate::file::FileService::new(
                Arc::new(SqliteFileStore::new(&SqliteStorage::from_pool(
                    talos_store::test_fixtures::pool(&journal).clone(),
                ))),
                BTreeMap::from([("local".to_string(), file_operator)]),
                talos_config::FileStorageConfig::default(),
                std::env::temp_dir().join("talos-test-uploads"),
            )
            .unwrap(),
        );
        files.set_history(journal.clone());
        let worktrees = Arc::new(crate::workspace::WorktreeService::new(
            journal.clone(),
            config.talos_paths().talos_home.clone(),
        ));
        let fixture = capabilities.test_fixture_mut();
        fixture.worktrees = Some(worktrees.clone());
        fixture.environment = Some(Arc::new(
            crate::computer::Manager::new(
                Arc::new(std::sync::RwLock::new(config.clone())),
                Some(std::env::temp_dir()),
            )
            .with_files(Some(files))
            .with_worktrees(worktrees),
        ));
    }
    let peer_id = capabilities.peer_id().unwrap().to_owned();
    let mut service = TalosService::with_execution_capabilities(
        nodes,
        store.clone(),
        project_store,
        event_service,
        config,
        auth_service,
        user_service,
        capabilities,
    )
    .unwrap();
    let runtime_handle = crate::test_support::automation::AutomationHarness::new(
        service.turns().clone(),
        service
            .session_automation
            .clone()
            .expect("fixture session automation"),
        peer_id.clone(),
    );
    let runtime: crate::test_support::runtime::TestRuntimeSlot = Default::default();
    let _ = runtime.set(runtime_handle);
    service.set_coordinator_id(peer_id);
    service.message_queue = queue;
    service.test_runtime = runtime;
    (service, store, journal)
}

pub(crate) fn request_source() -> SessionSource {
    SessionSource::http()
}

pub(crate) fn create_session_params(
    session_id: &str,
    source: SessionSource,
    current_directory: Option<std::path::PathBuf>,
) -> CreateSessionRequest {
    CreateSessionRequest {
        provider_kind: Some(talos_types::AgentProviderKind::Kernel),
        node_id: None,
        session_id: session_id.to_string(),
        source,
        model_selection: None,
        user_permission_mode: None,
        project_id: None,
        current_directory,
    }
}

pub(crate) async fn assert_session_absent(store: &SqliteSessionStore, session_id: &str) {
    assert!(store
        .get_session_record(session_id)
        .await
        .expect("session read should succeed")
        .is_none());
}

pub(crate) async fn assert_session_creation_rolled_back(
    service: &TalosService,
    store: &SqliteSessionStore,
    session_id: &str,
) {
    assert_session_absent(store, session_id).await;
    let recovery_error = service
        .events
        .recover_timeline(session_id, None, 32)
        .await
        .expect_err("a missing binding must reject timeline recovery");
    assert!(recovery_error.is_code(talos_error::ErrorCode::EventCursorExpired));
    let active_error = service
        .events
        .event_service()
        .read_active_turn(session_id)
        .await
        .expect_err("a missing binding must reject active turn lookup");
    assert!(active_error.is_code(talos_error::ErrorCode::EventCursorExpired));
}

pub(crate) async fn seed_execution_fixture(
    service: &TalosService,
    product: &SqliteSessionStore,
    journal: &talos_store::SqliteExecutionStore,
    events: Vec<talos_agent_api::AgentEvent>,
    continuation: Option<talos_agent_api::AgentContinuationRef>,
) {
    crate::test_support::runtime::seed_execution_events(
        service.turns(),
        product,
        journal,
        events,
        continuation,
    )
    .await;
}

pub(crate) async fn service_from_caps(
    storage: Arc<SqliteStorage>,
    config: &TalosConfig,
    caps: crate::ExecutionCapabilities,
) -> (TalosService, Arc<SqliteSessionStore>) {
    use talos_store::node::NodeStore;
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
        crate::NodeAccess::local(nodes, Default::default()),
        sessions.clone(),
        projects,
        Arc::new(TimelineEventService::new(sessions.clone())),
        config.clone(),
        auth.clone(),
        auth,
        caps,
    )
    .unwrap();
    (svc, sessions)
}

pub(crate) fn init_git_worktrees(
    root: &std::path::Path,
    names: &[&str],
) -> (std::path::PathBuf, Vec<std::path::PathBuf>) {
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        assert!(std::process::Command::new("git")
            .current_dir(&repo)
            .args(args)
            .status()
            .unwrap()
            .success());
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
    let worktrees = names
        .iter()
        .map(|n| {
            let p = root.join(n);
            git(&["worktree", "add", "--detach", p.to_str().unwrap()]);
            p
        })
        .collect();
    (repo, worktrees)
}

pub(crate) async fn seed_completed_unsettled_turn(
    service: &TalosService,
    journal: &talos_store::SqliteExecutionStore,
    actor: &Actor,
    sid: &str,
    tid: &str,
    with_notice: bool,
) {
    if service.sessions.load_record(sid).await.unwrap().is_none() {
        service.create_http_session(actor, sid).await.unwrap();
    }
    let rec = service.sessions.load_record(sid).await.unwrap().unwrap();
    let id = AgentTurnRef::new(sid, tid);
    let context = service
        .sessions
        .build_agent_context(&rec, id.clone())
        .await
        .unwrap();
    let scope = context.session.clone();
    let mut user_input = crate::test_support::test_user_input("recover me");
    if with_notice {
        user_input
            .content
            .push(talos_types::AgentUserContent::SkillSelection {
                name: "goal".into(),
                path: "/verified-system/goal/SKILL.md".into(),
            });
    }
    let input = crate::turns::completed_agent_user_input(
        &id.turn_id,
        &format!("{tid}-msg"),
        user_input,
        1_700_000_000,
    )
    .unwrap();
    let events = crate::test_support::canonical_user_admission(id.clone(), input.clone(), 1, true);
    let command = agent_protocol::AgentExecutionCommand::Run {
        params: Box::new(agent_protocol::AgentRunParams {
            child_start: None,
            agent_origin: None,
            session_input: None,
            context,
            input,
            subagent_limit: None,
            command: None,
            automation_origin: None,
            intent: agent_protocol::AgentRunIntent::Start,
        }),
    };
    let mut reducer = agent_protocol::AgentEventReducer::new(id.clone());
    events
        .iter()
        .for_each(|e| reducer.apply(e.clone()).unwrap());
    journal
        .admit(&scope, &command, events, &reducer.checkpoint())
        .await
        .unwrap();
    let metrics = AgentRunMetrics {
        usage: TokenUsage {
            input_tokens: 4,
            output_tokens: 6,
            total_tokens: 10,
            ..Default::default()
        },
        ..Default::default()
    };
    let terminal: Vec<_> = [
        CanonicalAgentEventPayload::MetricsUpdated(metrics.clone()),
        CanonicalAgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason: talos_agent_api::AgentStopReason::EndTurn,
        }),
    ]
    .into_iter()
    .map(|payload| {
        let e = CanonicalAgentEvent {
            identity: id.clone(),
            sequence: reducer.next_sequence(),
            occurred_at: 1_700_000_001,
            payload,
        };
        reducer.apply(e.clone()).unwrap();
        e
    })
    .collect();
    journal
        .append(
            &scope,
            terminal,
            &reducer.checkpoint(),
            Some(agent_protocol::AgentExecutionSettlement::Finished {
                missing_registration: with_notice.then_some(talos_types::AutomationMode::Goal),
                metrics,
                memory_usage: vec![],
            }),
        )
        .await
        .unwrap();
}
