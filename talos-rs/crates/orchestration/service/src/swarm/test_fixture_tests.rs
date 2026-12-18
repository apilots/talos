//! Deterministic real-Harness + real-Git-worktree fixture for `SwarmService` tests.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use agent_protocol::{AgentRunParams, AgentSessionContext};
use async_trait::async_trait;
use opendal::{services::Memory, Operator};
use talos_agent::{
    AgentOperationControl, AgentProvider, AgentSession, SessionCompactionParams,
    SessionCompactionResult, SessionTurnParams, SessionTurnResult,
};
use talos_agent_api::{
    AgentAssistantText, AgentAssistantTextPhase, AgentContinuationRef, AgentMessageBlockContent,
    AgentMessageBlockStatus, AgentMessageRole, AgentMessageStatus, AgentPendingInput,
    AgentStopReason,
};
use talos_agent_store::swarm::SwarmStore;
use talos_auth::{AuthService, RequestIdentity, UserDto, UserService};
use talos_config::{
    FileStorageConfig, ProviderModelConfig, TalosPaths, WorkspaceDefinition, DEFAULT_WORKSPACE_ID,
};
use talos_coordinator::AgentCoordinator;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_storage::SqliteStorage;
use talos_store::file::DatabaseFileStore;
use talos_store::node::DatabaseAgentNodeStore;
use talos_store::profile::{DatabaseProfileStore, ProfileStore};
use talos_store::project::StorageProjectStore;
use talos_store::session::{
    DatabaseSessionStore, SessionRecord, SessionStore, SessionTreeIdentity,
};
use talos_types::talos::SessionSource;
use talos_types::{
    AgentCaller, ModelRef, ModelSelection, PendingUserAction, QuestionParams, SessionConf,
    SessionKind, SwarmAction, SwarmManagementAction, SwarmMemberRole, SwarmPlanMemberSpec,
    SwarmToolRequest, SwarmWorkspaceMode, TalosConfig, UserActionParams, UserActionState,
    DEFAULT_SESSION_TITLE,
};
use tokio::sync::Notify;

use crate::test_support::recording_provider::RecordingAgentCoordinator;
use crate::test_support::run_test_migrations;
use crate::{Actor, AgentNodeService, FileService, TalosService, TimelineEventService};

pub(super) struct HeldTurn {
    pub session_id: String,
    pub turn_id: String,
    pub agent_id: String,
    pub prompt: String,
    pub inputs: Mutex<Vec<String>>,
    input_notify: Notify,
    release_notify: Notify,
    fail_with: Mutex<Option<TalosError>>,
}

impl HeldTurn {
    pub fn caller(&self) -> AgentCaller {
        AgentCaller {
            session_id: self.session_id.clone(),
            turn_id: self.turn_id.clone(),
            agent_id: self.agent_id.clone(),
        }
    }

    pub fn release(&self) {
        self.release_notify.notify_waiters();
    }

    pub fn fail(&self, error: TalosError) {
        *self.fail_with.lock().unwrap() = Some(error);
        self.release_notify.notify_waiters();
    }

    pub async fn wait_for_inputs(&self, count: usize) -> Vec<String> {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let snap = self.inputs.lock().unwrap().clone();
                if snap.len() >= count {
                    return snap;
                }
                self.input_notify.notified().await;
            }
        })
        .await
        .expect("timed out waiting for running turn input")
    }
}

#[derive(Clone)]
pub(super) enum ScriptedTurnBehavior {
    Complete(String),
    Hold,
    WaitForApproval { action_id: String, call_id: String },
}

#[derive(Default)]
pub(super) struct SwarmExecutionDriver {
    per_session: Mutex<HashMap<String, VecDeque<ScriptedTurnBehavior>>>,
    default_hold_subagents: Mutex<bool>,
    pub runs: Mutex<Vec<AgentRunParams>>,
    run_notify: Notify,
    held_turns: Mutex<Vec<Arc<HeldTurn>>>,
    held_notify: Notify,
}

impl SwarmExecutionDriver {
    pub fn push_session_behavior(&self, session_id: &str, behavior: ScriptedTurnBehavior) {
        self.per_session
            .lock()
            .unwrap()
            .entry(session_id.to_owned())
            .or_default()
            .push_back(behavior);
    }

    pub fn set_hold_subagents_by_default(&self, hold: bool) {
        *self.default_hold_subagents.lock().unwrap() = hold;
    }

    pub fn runs_for(&self, session_id: &str) -> Vec<AgentRunParams> {
        self.runs
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.context.session.session_id == session_id)
            .cloned()
            .collect()
    }

    pub async fn wait_for_session_runs(
        &self,
        session_id: &str,
        count: usize,
    ) -> Vec<AgentRunParams> {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let matching = self.runs_for(session_id);
                if matching.len() >= count {
                    return matching;
                }
                self.run_notify.notified().await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {count} run(s) on session {session_id}"))
    }

    pub async fn wait_for_held_turn(&self, session_id: &str) -> Arc<HeldTurn> {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                {
                    let mut held = self.held_turns.lock().unwrap();
                    if let Some(pos) = held.iter().position(|h| h.session_id == session_id) {
                        return held.remove(pos);
                    }
                }
                self.held_notify.notified().await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for held turn on session {session_id}"))
    }
}

#[derive(Clone)]
pub(super) struct ScriptedSwarmProvider {
    driver: Arc<SwarmExecutionDriver>,
    capabilities: agent_protocol::AgentCapabilities,
}

impl ScriptedSwarmProvider {
    pub fn new(driver: Arc<SwarmExecutionDriver>) -> Self {
        Self {
            driver,
            capabilities: agent_protocol::AgentCapabilities {
                dynamic_input: true,
                durable_continuation: true,
                user_actions: vec![agent_protocol::AgentUserActionKind::Question],
                ..Default::default()
            },
        }
    }
}

impl AgentProvider for ScriptedSwarmProvider {
    type Session = Self;

    fn capabilities(&self) -> &agent_protocol::AgentCapabilities {
        &self.capabilities
    }

    async fn session(
        &self,
        _ctx: AgentSessionContext,
        _ctrl: AgentOperationControl,
    ) -> TalosResult<Self> {
        Ok(self.clone())
    }

    async fn shutdown(&self, _ctrl: AgentOperationControl) -> TalosResult<()> {
        Ok(())
    }
}

fn extract_prompt_text(message: &talos_agent_api::AgentMessage) -> String {
    message
        .blocks
        .iter()
        .find_map(|b| match &b.content {
            AgentMessageBlockContent::UserContent(talos_types::AgentUserContent::Text { text }) => {
                Some(text.clone())
            }
            _ => None,
        })
        .unwrap_or_default()
}

impl AgentSession for ScriptedSwarmProvider {
    async fn turn(&self, mut turn: SessionTurnParams) -> TalosResult<SessionTurnResult> {
        let session_id = turn.context.session.session_id.clone();
        let prompt = extract_prompt_text(&turn.initial_input);
        let run_params = AgentRunParams {
            subagent_limit: None,
            command: None,
            automation_origin: None,
            context: turn.context.clone(),
            input: turn.initial_input.clone(),
            intent: if turn.continuation.is_some() {
                agent_protocol::AgentRunIntent::RespondUserAction
            } else {
                agent_protocol::AgentRunIntent::Start
            },
        };
        self.driver.runs.lock().unwrap().push(run_params);
        self.driver.run_notify.notify_waiters();

        let is_subagent = matches!(
            turn.context.tree_identity,
            talos_types::SessionTreeIdentity::Subagent { .. }
        );
        let behavior = self
            .driver
            .per_session
            .lock()
            .unwrap()
            .get_mut(&session_id)
            .and_then(VecDeque::pop_front)
            .unwrap_or_else(|| {
                if turn.continuation.is_some() {
                    ScriptedTurnBehavior::Complete("RESUMED_OK".into())
                } else if is_subagent && *self.driver.default_hold_subagents.lock().unwrap() {
                    ScriptedTurnBehavior::Hold
                } else {
                    ScriptedTurnBehavior::Complete("OK".into())
                }
            });

        match behavior {
            ScriptedTurnBehavior::WaitForApproval { action_id, call_id } => {
                Ok(SessionTurnResult::WaitingForInput {
                    pending: Box::new(AgentPendingInput::UserAction {
                        action: PendingUserAction {
                            action_id,
                            call_id,
                            item_id: None,
                            state: UserActionState::Pending,
                            params: UserActionParams::Question(QuestionParams {
                                header: "Approve".into(),
                                question: "Proceed with risky command?".into(),
                                options: vec![],
                            }),
                        },
                    }),
                    continuation: AgentContinuationRef {
                        opaque_id: "swarm-cont-1".into(),
                    },
                })
            }
            ScriptedTurnBehavior::Hold => {
                let held = Arc::new(HeldTurn {
                    session_id: session_id.clone(),
                    turn_id: turn.context.turn_id.clone(),
                    agent_id: turn.context.session.agent_id.clone(),
                    prompt,
                    inputs: Mutex::new(Vec::new()),
                    input_notify: Notify::new(),
                    release_notify: Notify::new(),
                    fail_with: Mutex::new(None),
                });
                self.driver.held_turns.lock().unwrap().push(held.clone());
                self.driver.held_notify.notify_waiters();
                let cancel = turn.control.cancellation();
                loop {
                    tokio::select! {
                        _ = held.release_notify.notified() => break,
                        _ = cancel.requested() => {
                            return Err(TalosError::new(ErrorCode::Cancelled, "Turn interrupted."));
                        }
                        delivery = turn.input.receive() => {
                            let Some(delivery) = delivery else { break; };
                            let text = extract_prompt_text(delivery.input());
                            delivery.accept();
                            held.inputs.lock().unwrap().push(text);
                            held.input_notify.notify_waiters();
                        }
                    }
                }
                if let Some(err) = held.fail_with.lock().unwrap().take() {
                    return Err(err);
                }
                emit_assistant_reply(&mut turn, "HELD_DONE").await?;
                Ok(SessionTurnResult::Completed {
                    stop_reason: AgentStopReason::EndTurn,
                })
            }
            ScriptedTurnBehavior::Complete(text) => {
                emit_assistant_reply(&mut turn, &text).await?;
                Ok(SessionTurnResult::Completed {
                    stop_reason: AgentStopReason::EndTurn,
                })
            }
        }
    }

    async fn compact(&self, _: SessionCompactionParams) -> TalosResult<SessionCompactionResult> {
        unreachable!("compaction unused in swarm tests")
    }

    async fn clear(&self, _: AgentOperationControl) -> TalosResult<()> {
        Ok(())
    }

    async fn close(&self, _: AgentOperationControl) -> TalosResult<()> {
        Ok(())
    }
}

async fn emit_assistant_reply(turn: &mut SessionTurnParams, text: &str) -> TalosResult<()> {
    let msg = turn.events.start_message(AgentMessageRole::Agent).await?;
    let blk = turn
        .events
        .start_block(
            &msg,
            AgentMessageBlockContent::AssistantText(AgentAssistantText {
                phase: AgentAssistantTextPhase::FinalAnswer,
                text: text.to_owned(),
            }),
        )
        .await?;
    turn.events
        .complete_block(&blk, AgentMessageBlockStatus::Completed)
        .await?;
    turn.events
        .complete_message(&msg, AgentMessageStatus::Completed)
        .await
}

struct SwarmTestAuth;

#[async_trait]
impl AuthService for SwarmTestAuth {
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
impl UserService for SwarmTestAuth {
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

pub(super) fn swarm_test_config(root: &Path) -> TalosConfig {
    let home = root.join(".talos");
    let mut cfg = TalosConfig::default()
        .with_runtime_paths(TalosPaths::from_home(home))
        .with_workspace_definition(WorkspaceDefinition::new(
            DEFAULT_WORKSPACE_ID,
            root.to_path_buf(),
        ));
    cfg.llm.model = "claude-sonnet".to_string();
    cfg.llm.anthropic.models = vec![
        ProviderModelConfig {
            name: "Claude Sonnet".to_string(),
            context_window: 128_000,
            ..ProviderModelConfig::new("claude-sonnet".to_string())
        },
        ProviderModelConfig {
            name: "Claude Opus".to_string(),
            context_window: 128_000,
            ..ProviderModelConfig::new("claude-opus".to_string())
        },
    ];
    cfg
}

pub(super) fn model_sel(id: &str) -> ModelSelection {
    ModelSelection::without_reasoning(ModelRef {
        provider: "anthropic".into(),
        id: id.into(),
    })
}

pub(super) struct SwarmTestFixture {
    pub service: TalosService,
    pub session_store: Arc<DatabaseSessionStore>,
    pub swarm_store: Arc<SwarmStore>,
    pub storage: Arc<SqliteStorage>,
    pub swarm_storage: Arc<SqliteStorage>,
    pub timeline: Arc<TimelineEventService>,
    pub journal: Arc<talos_agent_store::WorkerExecutionStore>,
    pub driver: Arc<SwarmExecutionDriver>,
    pub repo_dir: PathBuf,
    _swarm_runtime: Arc<talos_agent_swarm::SwarmService>,
    _temp: tempfile::TempDir,
}

impl SwarmTestFixture {
    pub async fn new() -> Self {
        Self::with_config_customize(|_| {}).await
    }

    pub async fn with_config_customize(customize: impl FnOnce(&mut TalosConfig)) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let repo_dir = base.join("repo");
        std::fs::create_dir_all(&repo_dir).unwrap();
        git(
            &repo_dir,
            &["init", "--quiet", "--template=", "--initial-branch=main"],
        );
        std::fs::write(repo_dir.join("README.md"), "initial\n").unwrap();
        git(&repo_dir, &["add", "README.md"]);
        git(&repo_dir, &["commit", "--quiet", "-m", "initial commit"]);

        let mut config = swarm_test_config(&base);
        customize(&mut config);

        let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
        run_test_migrations(storage.pool()).await;
        let session_store = Arc::new(DatabaseSessionStore::new(storage.clone()).await.unwrap());
        let swarm_path = base.join("swarm.sqlite");
        let swarm_store = Arc::new(SwarmStore::open_worker_store(&swarm_path).await.unwrap());
        let swarm_storage = Arc::new(
            SqliteStorage::new(swarm_path.to_str().unwrap())
                .await
                .unwrap(),
        );
        let profile_store: Arc<dyn ProfileStore> = Arc::new(DatabaseProfileStore::new(&storage));
        let project_store = Arc::new(StorageProjectStore::new(storage.clone()).await.unwrap());
        let nodes = AgentNodeService::new(Arc::new(DatabaseAgentNodeStore::new(&storage)));
        let file_store = Arc::new(DatabaseFileStore::new(&storage));
        let op = Operator::new(Memory::default()).unwrap().finish();
        let files = Arc::new(
            FileService::new(
                file_store,
                project_store.clone(),
                BTreeMap::from([("local".into(), op)]),
                FileStorageConfig::default(),
                base.join("uploads"),
            )
            .unwrap(),
        );
        let timeline = Arc::new(TimelineEventService::new(session_store.clone()));
        let driver = Arc::new(SwarmExecutionDriver::default());
        let base_coord: Arc<dyn AgentCoordinator> = Arc::new(RecordingAgentCoordinator);
        let env_coord = crate::test_support::with_environment(base_coord, config.clone()).await;
        let (durable, journal) = crate::test_worker::durable_with_provider(
            env_coord,
            ScriptedSwarmProvider::new(driver.clone()),
        )
        .await;
        let manager = Arc::new(
            talos_worker::manager::Manager::new(
                Arc::new(RwLock::new(config.clone())),
                Some(config.talos_paths().talos_home.clone()),
            )
            .with_worktrees(Arc::new(
                talos_worker::workspace::WorkerWorktreeService::new(
                    journal.clone(),
                    config.talos_paths().talos_home.clone(),
                ),
            )),
        );
        let coordinator = crate::test_support::with_retained_worker_environment(
            durable.clone(),
            manager,
            durable,
        );
        let auth = Arc::new(SwarmTestAuth);
        let service = TalosService::new(
            coordinator,
            nodes,
            session_store.clone(),
            session_store.clone(),
            project_store,
            profile_store,
            files,
            timeline.clone(),
            config,
            auth.clone(),
            auth,
        );
        let swarm_runtime = talos_worker::start_worker_swarm(
            journal.clone(),
            swarm_store.clone(),
            "embedded".into(),
            service.embedded_swarm_ports(),
        )
        .unwrap();
        service.bind_embedded_swarm(&swarm_runtime).unwrap();

        Self {
            service,
            session_store,
            swarm_store,
            swarm_storage,
            storage,
            timeline,
            journal,
            driver,
            repo_dir,
            _swarm_runtime: swarm_runtime,
            _temp: temp,
        }
    }

    pub async fn create_primary_session(&self, actor: &Actor, session_id: &str) {
        let source = SessionSource::http();
        let record = SessionRecord {
            id: session_id.to_owned(),
            session_kind: SessionKind::Standard,
            agent_id: "default".into(),
            execution_node_id: "embedded".into(),
            tree_identity: SessionTreeIdentity::Primary,
            workspace_id: DEFAULT_WORKSPACE_ID.into(),
            title: DEFAULT_SESSION_TITLE.into(),
            user_id: actor.user_id.clone(),
            source_type: source.source_type,
            source_provider: source.source_provider,
            channel_id: None,
            thread_id: None,
            environment: None,
            created_at: 1_700_000_000,
            last_activity: 1_700_000_000,
            message_count: 0,
            latest_turn_seq: 0,
            memory_processed_until_event_seq: 0,
            usage: Default::default(),
            conf: SessionConf {
                model_selection: Some(model_sel("claude-sonnet")),
                user_permission_mode: None,
            },
            project_id: None,
            current_directory: Some(self.repo_dir.clone()),
            pinned: false,
        };
        self.session_store
            .insert_session_record(&record)
            .await
            .unwrap();
    }

    /// Starts a held running turn on `session_id` so tool calls can execute as trusted `AgentCaller`.
    pub async fn begin_held_turn(
        &self,
        actor: &Actor,
        session_id: &str,
        text: &str,
    ) -> Arc<HeldTurn> {
        self.wait_until("session idle before starting held turn", || async {
            self.timeline
                .get_active_turn(session_id)
                .await
                .unwrap()
                .is_none()
        })
        .await;
        self.driver
            .push_session_behavior(session_id, ScriptedTurnBehavior::Hold);
        self.service
            .start_turn(
                actor,
                SessionSource::http(),
                crate::test_support::start_turn_request(session_id, text),
                None,
            )
            .await
            .unwrap();
        self.driver.wait_for_held_turn(session_id).await
    }

    pub async fn wait_until<F, Fut>(&self, desc: &str, mut predicate: F)
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = bool>,
    {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                self._swarm_runtime.reconcile_now().await.unwrap();
                if predicate().await {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for condition: {desc}"));
    }
}

pub(super) fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=SwarmTest",
            "-c",
            "user.email=swarm@example.test",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

pub(super) fn tool_req(
    caller: &AgentCaller,
    call_id: &str,
    action: impl Into<SwarmAction>,
) -> SwarmToolRequest {
    SwarmToolRequest {
        caller: caller.clone(),
        call_id: call_id.into(),
        action: action.into(),
    }
}

pub(super) fn sample_plan_action() -> SwarmManagementAction {
    SwarmManagementAction::PlanPreview {
        objective: "Build modular swarm slice".into(),
        success_criteria: vec!["All tests pass".into()],
        members: vec![
            SwarmPlanMemberSpec {
                name: "parser".into(),
                role: SwarmMemberRole::Worker,
                workspace_mode: SwarmWorkspaceMode::Worktree,
                model_selection: None,
                owned_paths: vec!["src/parser.rs".into()],
                exclusions: vec!["src/main.rs".into()],
                responsibility: "Implement parser".into(),
            },
            SwarmPlanMemberSpec {
                name: "verifier".into(),
                role: SwarmMemberRole::Verifier,
                workspace_mode: SwarmWorkspaceMode::Inherit,
                model_selection: None,
                owned_paths: vec![],
                exclusions: vec![],
                responsibility: "Verify parser".into(),
            },
        ],
        max_concurrency: Some(4),
        budget: None,
        cost_warning: Some("Up to 2 concurrent subagents".into()),
        rationale: Some("Independent slices".into()),
    }
}
