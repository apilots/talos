use std::sync::Arc;

use talos_agent_api::{SubmitTurnInputRequest, SubmitTurnInputResponse};
use talos_auth::{AuthService, UserService};
use talos_coordinator::AgentCoordinator;
use talos_error::TalosError;
use talos_store::profile::ProfileStore;
use talos_store::project::ProjectStore;
use talos_store::session::{AgentExecutionStore, SessionRecord, SessionStore};
use talos_types::{
    AgentTreeSnapshot, FollowUpSubagentRequest, InterruptSubagentRequest, ListSubagentsRequest,
    MessageQueue, MessageQueueAddRequest, MessageQueueDeleteRequest, MessageQueueListRequest,
    MessageQueueReorderRequest, MessageQueueStartRequest, MessageQueueUpdateRequest,
    OptionalCurrentDirectoryPatch, RetryTurnRequest as SharedRetryTurnRequest, SendMessageResult,
    SendSubagentMessageRequest, SessionConfigOverridePolicy, SessionInfo, SessionListRequest,
    SessionPatch, SpawnSubagentRequest, StartTurnRequest, StartTurnResponse, SubagentSnapshot,
    SubagentSpawnResult, TalosConfig, WaitSubagentRequest,
};

use super::types::ServiceResult;
use crate::access::{CreateSessionRequest, ResourceAccessService};
use crate::file::FileService;
use crate::project::ProjectService;
use crate::session::SessionService;
use crate::subagent::SubagentService;
use crate::turn::{StartTurnReservation, TurnRetryParams, TurnService};
use crate::{
    AccountService, Actor, ProfileService, SessionHistoryService, SessionMessageQueueService,
    TimelineEventService, TimelineSubscriptionService,
};

#[path = "../automation/goal_loop/facade.rs"]
mod automation_api;
#[path = "../automation/native_jobs_facade.rs"]
mod native_jobs_api;
#[path = "../swarm/facade.rs"]
mod swarm_api;

#[path = "management_host.rs"]
mod management_host;
pub use management_host::ManagementHost;

#[path = "config.rs"]
mod config;
#[path = "desktop.rs"]
mod desktop;
#[path = "worker_session_effects.rs"]
mod worker_session_effects;
pub use worker_session_effects::{WorkerSessionEffect, WorkerSessionEffectResult};

#[path = "environment.rs"]
mod environment;
#[path = "interrupt.rs"]
mod interrupt;
#[path = "mcp_oauth.rs"]
mod mcp_oauth;
pub use mcp_oauth::McpPersonalCallback;
#[path = "fork.rs"]
mod fork;
#[path = "git_checkout.rs"]
mod git_checkout;
#[path = "maintenance.rs"]
mod maintenance;
#[path = "message_queue.rs"]
mod message_queue;
#[path = "plugins.rs"]
mod plugins;
#[path = "project_fs.rs"]
mod project_fs;
#[path = "session_deletion.rs"]
mod session_deletion;

#[path = "file_preview.rs"]
mod file_preview;
#[path = "timeline_access.rs"]
mod timeline_access;
#[path = "trajectory.rs"]
mod trajectory;

#[path = "agent_inventory.rs"]
mod agent_inventory;
#[path = "personal_agent_catalog.rs"]
mod personal_agent_catalog;
#[path = "personal_agents.rs"]
mod personal_agents;

#[derive(Clone)]
pub struct TalosService {
    agent_metadata: Option<Arc<talos_store::personal_agent::StorageAgentMetadataStore>>,
    product_config_store: Arc<dyn talos_config::ConfigStore>,
    file_preview_base_url: Option<String>,
    file_previews:
        Arc<std::sync::Mutex<std::collections::HashMap<String, Arc<file_preview::PreviewGrant>>>>,
    desktop_ingress: Arc<std::sync::RwLock<Option<Arc<dyn crate::DesktopIngress>>>>,
    desktop_routes:
        Arc<std::sync::Mutex<std::collections::HashMap<[u8; 32], desktop::ViewerRoute>>>,
    management_host: Arc<std::sync::RwLock<Option<std::sync::Weak<dyn ManagementHost>>>>,
    oauth_relay_origin: String,
    node_type: talos_types::NodeType,
    oauth_routes:
        Arc<std::sync::Mutex<std::collections::HashMap<[u8; 32], Arc<mcp_oauth::McpRelayRoute>>>>,
    oauth_capacity: Arc<tokio::sync::Semaphore>,
    access: ResourceAccessService,
    sessions: Arc<SessionService>,
    pub account: AccountService,
    pub nodes: crate::ProductNodeAccess,
    pub profile: ProfileService,
    turns: TurnService,
    swarm: Arc<std::sync::OnceLock<std::sync::Weak<crate::swarm::SwarmService>>>,
    pub events: TimelineSubscriptionService,
    history: SessionHistoryService,
    message_queue: SessionMessageQueueService,
    subagents: SubagentService,
    pub files: Arc<FileService>,
    execution_gate: Arc<agent_protocol::NodeAdmissionGates>,
    native_jobs: Arc<std::sync::OnceLock<Arc<crate::automation::native_jobs::NativeJobService>>>,
}

impl TalosService {
    /// Persist an ordinary Agent-tree binding for a lease-authorized Worker.
    /// This intentionally does not start a Turn or implement any team policy.
    pub async fn stage_worker_child_binding(
        &self,
        parent: SessionRecord,
        turn: talos_types::AgentTurnRef,
        path: talos_types::AgentPath,
        parent_model: talos_types::ModelSelection,
        member_model: Option<talos_types::ModelSelection>,
    ) -> talos_error::TalosResult<SessionRecord> {
        self.turns.validate_subagent_depth(&path)?;
        self.sessions
            .stage_child_binding(parent, turn, path, parent_model, member_model)
            .await
    }

    /// Stop product admission and detach independent remote observations without
    /// cancelling their Worker execution. Local delivery remains joined by drain.
    pub fn begin_execution_drain(&self) {
        self.turns.begin_execution_drain();
    }

    /// The host stops product admissions and scheduling first, keeping the source
    /// Harness and model resources available until product delivery finishes.
    pub async fn drain_execution_delivery(&self) {
        self.turns.drain_execution_delivery().await;
    }

    pub fn set_coordinator_id(&self, peer_id: String) {
        self.sessions.set_coordinator_id(peer_id);
    }

    /// Share the local runtime fence with the cohosted Worker through composition.
    pub fn set_session_owner(&self, owner: talos_run_control::SessionOwner) {
        self.turns.set_session_owner(owner);
    }

    /// Configure product scheduling independently of the local runtime fence.
    pub fn set_session_scan_scope(&self, scope: agent_protocol::SessionScanScope) {
        self.turns.set_session_scan_scope(scope);
    }

    pub fn background_scan_enabled(&self) -> bool {
        self.turns.background_scan_enabled()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        coordinator: Arc<dyn AgentCoordinator>,
        nodes: impl Into<crate::ProductNodeAccess>,
        session_store: Arc<dyn SessionStore>,
        agent_execution_store: Arc<dyn AgentExecutionStore>,
        project_store: Arc<dyn ProjectStore>,
        profile_store: Arc<dyn ProfileStore>,
        files: Arc<FileService>,
        event_service: Arc<TimelineEventService>,
        base_config: TalosConfig,
        auth_service: Arc<dyn AuthService>,
        user_service: Arc<dyn UserService>,
    ) -> Self {
        Self::assemble(
            coordinator,
            nodes,
            session_store,
            agent_execution_store,
            project_store,
            profile_store,
            files,
            event_service,
            base_config,
            auth_service,
            user_service,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn assemble(
        coordinator: Arc<dyn AgentCoordinator>,
        nodes: impl Into<crate::ProductNodeAccess>,
        session_store: Arc<dyn SessionStore>,
        agent_execution_store: Arc<dyn AgentExecutionStore>,
        project_store: Arc<dyn ProjectStore>,
        profile_store: Arc<dyn ProfileStore>,
        files: Arc<FileService>,
        event_service: Arc<TimelineEventService>,
        base_config: TalosConfig,
        auth_service: Arc<dyn AuthService>,
        user_service: Arc<dyn UserService>,
    ) -> Self {
        let nodes = nodes.into();
        let restrict_embedded = base_config.talos.worker.runtime.is_some();
        let sessions = SessionService::new(
            session_store.clone(),
            project_store.clone(),
            base_config.clone(),
            coordinator.clone(),
        )
        .with_managed_nodes(nodes.clone());
        let sessions = Arc::new(if restrict_embedded {
            sessions.with_embedded_admin_auth(auth_service.clone())
        } else {
            sessions
        });
        let execution_gate = nodes.admission_gates();
        let projects = Arc::new(ProjectService::new(project_store.clone()));
        let message_queue = SessionMessageQueueService::new(
            base_config.agent.message_queue.max_messages_per_session,
        )
        .expect("message queue config must be validated before service assembly");
        let turns = TurnService::new(
            crate::turn::AgentExecutionDriver::new(
                coordinator.clone(),
                agent_execution_store.clone(),
                event_service.clone(),
                sessions.clone(),
            ),
            profile_store.clone(),
            message_queue.clone(),
            base_config.clone(),
            execution_gate.clone(),
        )
        .with_managed_workers(nodes.clone());
        let history = SessionHistoryService::new(event_service.clone());
        let subagents = SubagentService::new(
            sessions.clone(),
            Arc::new(turns.clone()),
            event_service.clone(),
        );

        Self {
            product_config_store: Arc::new(talos_config::YamlConfigStore::with_env_path(
                base_config.source_path(),
                base_config.talos_paths().env_file,
            )),
            agent_metadata: None,
            file_preview_base_url: base_config.storage.files.preview_base_url.clone(),
            file_previews: Default::default(),
            management_host: Default::default(),
            native_jobs: Default::default(),
            swarm: Default::default(),
            oauth_relay_origin: base_config.cloud.agent_base_url.clone(),
            node_type: talos_types::NodeType::Managed,
            oauth_routes: Arc::default(),
            oauth_capacity: Arc::new(tokio::sync::Semaphore::new(32)),
            desktop_ingress: Default::default(),
            desktop_routes: Default::default(),
            nodes: nodes.clone(),
            access: ResourceAccessService::with_services(
                coordinator.clone(),
                sessions.clone(),
                projects,
                restrict_embedded,
                Some(nodes),
            ),
            sessions,
            account: AccountService::new(
                auth_service,
                user_service,
                base_config.cloud.api_base_url.clone(),
            ),
            turns,
            profile: ProfileService::new(
                session_store.clone(),
                project_store,
                profile_store,
                base_config.agent.kernel.timezone.clone(),
            ),
            events: TimelineSubscriptionService::new(event_service.clone()),
            history,
            message_queue,
            subagents,
            files,
            execution_gate,
        }
    }

    /// Product assembly fixes execution ownership and browser callback policy.
    pub fn with_node_type(mut self, owner: talos_types::NodeType) -> Self {
        self.node_type = owner;
        self.events
            .set_shared_home(owner == talos_types::NodeType::Personal);
        self.access.set_node_type(owner);
        self.sessions.set_node_type(owner);
        self
    }

    pub async fn patch_session(
        &self,
        actor: &Actor,
        session_id: &str,
        patch: SessionPatch,
    ) -> ServiceResult<SessionInfo> {
        let session = self.access.load_session(actor, session_id).await?;
        if patch.is_pin_only() {
            let updated = self.access.patch_session(session, patch).await?;
            return self
                .session_for_client(actor, self.sessions.session_info(&updated).await?)
                .await;
        }
        let _ownership = self.turns.pin_session(session_id)?;
        let _execution_guard = self
            .execution_gate
            .for_node(&session.execution_node_id)
            .write_owned()
            .await;
        self.turns.preflight_projected_turn(&session).await?;
        let updated = self.access.patch_session(session, patch).await?;
        self.session_for_client(actor, self.sessions.session_info(&updated).await?)
            .await
    }

    pub async fn list_sessions(
        &self,
        actor: &Actor,
        mut request: SessionListRequest,
    ) -> ServiceResult<talos_types::SessionListResponse> {
        if let Some(node) = request.node_id.take() {
            request.node_id = Some(self.resolve_computer_metadata_node(actor, &node).await?);
        }
        let mut result = Vec::new();
        for info in self.access.list_sessions(actor, request).await? {
            result.push(self.session_for_client(actor, info).await?);
        }
        let ids = result
            .iter()
            .map(|session| session.id.clone())
            .collect::<Vec<_>>();
        let active_session_ids = self.sessions.active_session_ids(&ids).await?;
        let sessions = result
            .into_iter()
            .map(|session| talos_types::SessionListEntry {
                has_active_turn: active_session_ids.contains(&session.id),
                session,
            })
            .collect();
        Ok(talos_types::SessionListResponse { sessions })
    }

    /// Reads the authenticated user's Profile usage view.
    pub async fn read_profile(
        &self,
        actor: &Actor,
    ) -> ServiceResult<talos_types::ProfileReadResponse> {
        self.profile.read_profile(actor).await
    }

    pub async fn get_session(&self, actor: &Actor, session_id: &str) -> ServiceResult<SessionInfo> {
        self.get_session_with_options(
            actor,
            talos_types::SessionGetRequest {
                session_id: session_id.to_owned(),
                include_agent_identity: false,
            },
        )
        .await
    }

    pub async fn get_session_with_options(
        &self,
        actor: &Actor,
        request: talos_types::SessionGetRequest,
    ) -> ServiceResult<SessionInfo> {
        let record = self.access.load_session(actor, &request.session_id).await?;
        let mut info = self.sessions.session_info(&record).await?;
        if request.include_agent_identity {
            info.agent_id = Some(record.agent_id);
        }
        self.session_for_client(actor, info).await
    }

    pub async fn session_activity(
        &self,
        actor: &Actor,
        params: talos_types::SessionActivityParams,
    ) -> ServiceResult<talos_types::SessionActivityResponse> {
        let session = self.access.load_session(actor, &params.session_id).await?;
        self.sessions
            .ensure_execution_supported(&session.id)
            .await?;
        self.sessions
            .ensure_execution_product_binding(&session)
            .await?;
        let (_admission, environment) = self
            .active_worker_environment(actor, Some(&session.execution_node_id))
            .await?;
        environment
            .session_activity(
                agent_protocol::WorkerEnvironmentContext {
                    user_id: self.sessions.workspace_user_id(&session).await?,
                    username: actor.username.clone(),
                    workspace_id: Some(session.workspace_id),
                },
                talos_types::SessionActivityRequest {
                    session_id: session.id,
                    agent_id: session.agent_id,
                    action: params.action,
                },
            )
            .await
    }

    pub async fn get_session_subagents(
        &self,
        actor: &Actor,
        request: talos_types::SessionSubagentsRequest,
    ) -> ServiceResult<talos_types::SessionSubagentsResponse> {
        let root = self.access.load_session(actor, &request.session_id).await?;
        self.subagents.session_page(&root, request).await
    }

    pub async fn get_session_history(
        &self,
        actor: &Actor,
        request: talos_types::SessionHistoryRequest,
    ) -> ServiceResult<talos_agent_api::SessionHistoryResponse> {
        let _session = self
            .access
            .load_history_session(actor, &request.session_id)
            .await?;
        self.history
            .read_sorted(
                &request.session_id,
                request.cursor.as_deref(),
                request.limit,
                request.sort.unwrap_or_default(),
            )
            .await
    }

    pub async fn get_active_turn(
        &self,
        actor: &Actor,
        session_id: &str,
    ) -> ServiceResult<talos_agent_api::SessionActiveTurnResponse> {
        let _session = self.access.load_history_session(actor, session_id).await?;
        self.events.read_active_turn(session_id).await
    }

    async fn submit_start_turn(
        &self,
        actor: &Actor,
        source: talos_types::talos::SessionSource,
        mut request: StartTurnRequest,
        idempotency_key: Option<String>,
    ) -> ServiceResult<StartTurnResponse> {
        TurnService::validate_start_turn_request(&request)?;
        // Idempotency describes the public command, before host-local routing aliases.
        let command_request = request.clone();
        let conversation_node = self
            .nodes
            .managed_conversation_node(
                actor,
                crate::agent_node::ManagedConversationBinding {
                    session_id: &request.session_id,
                    project_id: request.project_id.as_deref(),
                    node_id: request.node_id.as_deref(),
                },
            )
            .await?;
        let managed_conversation = conversation_node.is_some();
        if managed_conversation && request.git_placement.is_some() {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "The Talo conversation does not accept Git placement.",
            ));
        }
        if let Some(node) = conversation_node.or(request.node_id.take()) {
            request.node_id = Some(self.connect_selected_computer(actor, &node).await?);
        }
        let session_id = request.session_id.clone();
        let existing_session = match self.access.load_session(actor, &session_id).await {
            Ok(session) => Some((Self::existing_turn_metadata(&session, &request)?, session)),
            Err(error) if error.is_code(talos_error::ErrorCode::ResourceNotFound) => None,
            Err(error) => return Err(error),
        };
        let _ownership = self.turns.pin_session(&session_id)?;
        let computer = existing_session
            .as_ref()
            .map(|(_, session)| session.execution_node_id.as_str())
            .or(request.node_id.as_deref())
            .unwrap_or("embedded");
        let computer = self.connect_selected_computer(actor, computer).await?;
        let wake_wait = if idempotency_key.is_some() {
            self.nodes.managed_request_wait(&computer).await?
        } else {
            std::time::Duration::ZERO
        };
        let prepared = match self
            .turns
            .reserve_start_turn(&command_request, idempotency_key.as_deref(), wake_wait)
            .await?
        {
            StartTurnReservation::Ready(prepared) => prepared,
            StartTurnReservation::Completed(response) => {
                if existing_session.is_none() {
                    self.access.load_session(actor, &session_id).await?;
                }
                if self.node_type == talos_types::NodeType::Personal && computer == "embedded" {
                    // The admission receipt can outlive the process projecting its result.
                    self.turns.reconcile_worker_events(&session_id).await?;
                } else {
                    self.turns.settle_pending_if_idle(&session_id).await?;
                }
                return Ok(response);
            }
        };
        let admission = match self.nodes.acquire_managed_worker(actor, &computer).await {
            Ok(admission) => admission,
            Err(error) => {
                self.turns.release_start_turn(prepared).await;
                return Err(error);
            }
        };
        // A materialized Talo conversation is the shared destination for concurrent sends.
        let creating_session = existing_session.is_none();
        let session_result = match existing_session {
            Some((patch, session)) => self.apply_start_turn_patch(session, patch).await,
            None => {
                self.access
                    .create_session(
                        actor,
                        CreateSessionRequest {
                            agent_id: request.agent_id.clone(),
                            node_id: request.node_id.clone(),
                            session_id: session_id.clone(),
                            source,
                            model_selection: request.model_selection.clone(),
                            user_permission_mode: request.user_permission_mode,
                            project_id: request.project_id.clone(),
                            current_directory: request.current_directory.clone(),
                        },
                    )
                    .await
            }
        };
        let session_result = match session_result {
            Err(error)
                if managed_conversation
                    && creating_session
                    && error.is_code(talos_error::ErrorCode::AlreadyExists) =>
            {
                async {
                    let session = self.access.load_session(actor, &session_id).await?;
                    let patch = Self::existing_turn_metadata(&session, &request)?;
                    self.apply_start_turn_patch(session, patch).await
                }
                .await
            }
            result => result,
        };
        let session = match session_result {
            Ok(session) => session,
            Err(error) => {
                self.turns.release_start_turn(prepared).await;
                return Err(error);
            }
        };
        let rollback_session = creating_session && !managed_conversation;
        // The original Turn admission acquires its own shared execution guard.
        drop(admission);
        let result = self
            .turns
            .submit_start_turn(session, request, prepared)
            .await;
        if let (true, Err(error)) = (rollback_session, &result) {
            if agent_protocol::AgentAdmissionUnconfirmed::contains(error)
                || crate::turn::WorkerPlacementAccepted::contains(error)
            {
                return result;
            }
            if let Err(error) = self
                .turns
                .run_when_session_idle(&session_id, || {
                    self.sessions.discard_unstarted_session(&session_id)
                })
                .await
            {
                tracing::error!(
                    session_id = %session_id,
                    error = %error,
                    "failed to discard newly created session after failed turn"
                );
            }
        }
        result
    }

    async fn apply_start_turn_patch(
        &self,
        session: SessionRecord,
        patch: SessionPatch,
    ) -> ServiceResult<SessionRecord> {
        self.turns.settle_pending_if_idle(&session.id).await?;
        if patch == SessionPatch::default() {
            return Ok(session);
        }
        if self.turns.session_owner().is_some() {
            self.turns.recover_if_orphan(&session).await?;
        }
        self.access.patch_session(session, patch).await
    }

    fn existing_turn_metadata(
        session: &SessionRecord,
        request: &StartTurnRequest,
    ) -> ServiceResult<SessionPatch> {
        if request
            .agent_id
            .as_ref()
            .is_some_and(|agent_id| agent_id != &session.agent_id)
        {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Session Agent binding is immutable.",
            ));
        }
        if request
            .node_id
            .as_ref()
            .is_some_and(|id| id != &session.execution_node_id)
        {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Session Worker binding is immutable",
            ));
        }
        if request
            .project_id
            .as_deref()
            .is_some_and(|project_id| session.project_id.as_deref() != Some(project_id))
        {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                format!("session '{}' project binding is immutable", session.id),
            ));
        }
        if request.user_permission_mode.is_some()
            && request.user_permission_mode != session.conf.user_permission_mode
            && matches!(&session.conf.model_selection, Some(m) if m.agent_options.is_some())
        {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Change Agent permissions through session/patch before starting a Turn",
            ));
        }
        let mut patch = SessionPatch::default();
        if let Some(selection) = request
            .model_selection
            .as_ref()
            .filter(|selection| Some(*selection) != session.conf.model_selection.as_ref())
        {
            patch.conf = Some(SessionConfigOverridePolicy::single_model_selection_conf(
                selection,
            ));
        }
        if let Some(current_directory) = request.current_directory.clone() {
            match session.current_directory.as_ref() {
                Some(bound) if bound != &current_directory => {
                    return Err(talos_error::TalosError::new(
                        talos_error::ErrorCode::InvalidRequest,
                        format!(
                            "session {} is bound to current_directory {}, but request used {}",
                            session.id,
                            bound.display(),
                            current_directory.display()
                        ),
                    ));
                }
                None => {
                    patch.current_directory = Some(OptionalCurrentDirectoryPatch::Set {
                        path: current_directory,
                    });
                }
                Some(_) => {}
            }
        }

        Ok(patch)
    }

    pub async fn start_turn(
        &self,
        actor: &Actor,
        source: talos_types::talos::SessionSource,
        request: StartTurnRequest,
        idempotency_key: Option<String>,
    ) -> ServiceResult<StartTurnResponse> {
        self.submit_start_turn(actor, source, request, idempotency_key)
            .await
    }

    /// Starts one child Session owned by the caller's active parent turn.
    pub async fn spawn_subagent(
        &self,
        request: SpawnSubagentRequest,
    ) -> ServiceResult<SubagentSpawnResult> {
        self.subagents.spawn(request).await
    }

    /// Sends a message to one authorized running child Turn.
    pub async fn send_subagent_message(
        &self,
        request: SendSubagentMessageRequest,
    ) -> ServiceResult<SendMessageResult> {
        self.subagents.send_message(request).await
    }

    /// Waits until one selected child reaches a terminal state or the timeout expires.
    pub async fn wait_subagent(
        &self,
        request: WaitSubagentRequest,
    ) -> ServiceResult<SubagentSnapshot> {
        self.subagents.wait(request).await
    }

    /// Requests cancellation of one authorized descendant Session.
    pub async fn interrupt_subagent(
        &self,
        request: InterruptSubagentRequest,
    ) -> ServiceResult<SubagentSnapshot> {
        self.subagents.interrupt(request).await
    }

    /// Starts another turn in an idle authorized descendant Session.
    pub async fn follow_up_subagent(
        &self,
        request: FollowUpSubagentRequest,
    ) -> ServiceResult<SubagentSnapshot> {
        self.subagents.follow_up(request).await
    }

    /// Lists the complete Agent tree rooted at the caller's collaboration root.
    pub async fn list_subagents(
        &self,
        request: ListSubagentsRequest,
    ) -> ServiceResult<AgentTreeSnapshot> {
        self.subagents.list(request).await
    }

    async fn submit_retry(
        &self,
        actor: &Actor,
        session_id: &str,
        request: TurnRetryParams,
    ) -> ServiceResult<StartTurnResponse> {
        let session = self.access.load_session(actor, session_id).await?;
        self.turns.submit_retry(actor, session, request).await
    }

    pub async fn retry_turn(
        &self,
        actor: &Actor,
        request: SharedRetryTurnRequest,
    ) -> ServiceResult<StartTurnResponse> {
        let session_id = request.session_id.clone();
        self.submit_retry(
            actor,
            &session_id,
            TurnRetryParams {
                input: request.input,
                client_message_id: request.client_message_id,
                retry_of_message_id: request.retry_of_message_id,
            },
        )
        .await
    }

    pub async fn compact_session(
        &self,
        actor: &Actor,
        session_id: &str,
    ) -> ServiceResult<SessionInfo> {
        let session = self.access.load_session(actor, session_id).await?;
        let ownership = self.turns.pin_session(session_id)?;
        self.ensure_session_write_allowed(&session).await?;
        let operation_id = uuid::Uuid::new_v4().simple().to_string();
        self.turns
            .compact_session(
                session,
                ownership,
                talos_agent_api::AgentTurnRef::new(session_id, format!("turn_{operation_id}")),
            )
            .await
    }

    pub async fn clear_session(
        &self,
        actor: &Actor,
        session_id: &str,
    ) -> ServiceResult<SessionInfo> {
        let session = self.access.load_session(actor, session_id).await?;
        let _ownership = self.turns.pin_session(session_id)?;
        let _execution_guard = self
            .execution_gate
            .for_node(&session.execution_node_id)
            .write_owned()
            .await;
        self.ensure_session_write_allowed(&session).await?;
        self.turns.prepare_session_destruction(&session).await?;
        self.access.clear_session(session).await
    }

    pub async fn close_session(&self, actor: &Actor, session_id: &str) -> ServiceResult<()> {
        let session = self.access.load_session(actor, session_id).await?;
        let _ownership = self.turns.pin_session(session_id)?;
        let _execution_guard = self
            .execution_gate
            .for_node(&session.execution_node_id)
            .write_owned()
            .await;
        self.ensure_session_write_allowed(&session).await?;
        self.access.close_session(session).await
    }

    async fn ensure_session_write_allowed(&self, session: &SessionRecord) -> ServiceResult<()> {
        self.turns.preflight_projected_turn(session).await?;
        let session_id = &session.id;
        if self
            .turns
            .canonical_active_turn(session_id)
            .await?
            .is_some()
        {
            return Err(TalosError::new(
                talos_error::ErrorCode::ActiveTurnRunning,
                format!("session `{session_id}` already has an active turn"),
            ));
        }
        Ok(())
    }

    pub async fn submit_turn_input(
        &self,
        actor: &Actor,
        request: SubmitTurnInputRequest,
    ) -> ServiceResult<SubmitTurnInputResponse> {
        let session = self.load_turn_input_session(actor, &request).await?;
        self.turns.submit_turn_input(session, request).await
    }
}

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "product_config_tests.rs"]
mod product_config_tests;
