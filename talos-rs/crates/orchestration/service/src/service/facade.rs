use std::sync::Arc;

use talos_agent_api::{SubmitTurnInputRequest, SubmitTurnInputResponse};
use talos_auth::{AuthService, UserService};
use talos_error::TalosError;
use talos_store::project::ProjectStore;
use talos_store::session::{SessionRecord, SessionStore};
use talos_types::{
    MessageQueue, MessageQueueAddRequest, MessageQueueDeleteRequest, MessageQueueListRequest,
    MessageQueueReorderRequest, MessageQueueStartRequest, MessageQueueUpdateRequest,
    OptionalCurrentDirectoryPatch, RetryTurnRequest as SharedRetryTurnRequest,
    SessionConfigOverridePolicy, SessionInfo, SessionListRequest, SessionPatch, StartTurnRequest,
    StartTurnResponse, TalosConfig,
};

use super::types::ServiceResult;
use crate::access::{CreateSessionRequest, ResourceAccessService};
#[path = "file_gateway/mod.rs"]
mod file_gateway;
use crate::project::ProjectService;
use crate::session::SessionService;
use crate::turn::{TurnRetryParams, TurnService};
use crate::{
    AccountService, Actor, SessionHistoryService, TimelineEventService, TimelineSubscriptionService,
};
pub use file_gateway::FileGateway;

#[path = "../automation/goal_loop/facade.rs"]
mod automation_api;
#[path = "../automation/native_jobs_facade.rs"]
mod native_jobs_api;

#[path = "management_host.rs"]
mod management_host;
pub use management_host::ManagementHost;

#[path = "config.rs"]
mod config;
#[path = "desktop.rs"]
mod desktop;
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
#[path = "session_send.rs"]
mod session_send;

#[path = "file_preview.rs"]
mod file_preview;
#[path = "timeline_access.rs"]
mod timeline_access;
#[path = "trajectory.rs"]
mod trajectory;

#[path = "agent_catalog.rs"]
mod agent_catalog;
#[path = "agent_inventory.rs"]
mod agent_inventory;
#[path = "agents.rs"]
mod agents;

#[derive(Clone)]
pub struct TalosService {
    agent_metadata: Option<Arc<dyn talos_store::agent::AgentStore>>,
    file_preview_base_url: Option<String>,
    file_previews:
        Arc<std::sync::Mutex<std::collections::HashMap<String, Arc<file_preview::PreviewGrant>>>>,
    desktop_ingress: Arc<std::sync::RwLock<Option<Arc<dyn crate::DesktopIngress>>>>,
    desktop_routes:
        Arc<std::sync::Mutex<std::collections::HashMap<[u8; 32], desktop::ViewerRoute>>>,
    management_host: Arc<std::sync::RwLock<Option<std::sync::Weak<dyn ManagementHost>>>>,
    oauth_relay_origin: String,
    runtime_policy: talos_types::RuntimePolicy,
    oauth_routes:
        Arc<std::sync::Mutex<std::collections::HashMap<[u8; 32], Arc<mcp_oauth::McpRelayRoute>>>>,
    oauth_capacity: Arc<tokio::sync::Semaphore>,
    access: ResourceAccessService,
    sessions: Arc<SessionService>,
    pub account: AccountService,
    pub nodes: crate::NodeAccess,
    turns: Arc<TurnService>,
    pub events: TimelineSubscriptionService,
    #[cfg(test)]
    message_queue: crate::SessionMessageQueueService,
    #[cfg(test)]
    test_runtime: crate::test_runtime::TestRuntimeSlot,
    pub files: Arc<FileGateway>,
    execution_gate: Arc<agent_protocol::KeyedLocks>,
    native_jobs: Arc<std::sync::OnceLock<Arc<crate::automation::native_jobs::NativeJobService>>>,
}

impl TalosService {
    /// Stop product admission and detach independent remote observations without
    /// cancelling their execution. Local delivery remains joined by drain.
    pub fn begin_execution_drain(&self) {
        self.turns.begin_execution_drain();
    }

    /// The host stops product admissions and scheduling first, keeping the source
    /// Harness and model resources available until product delivery finishes.
    pub async fn drain_execution_delivery(&self) {
        self.turns.drain_execution_delivery().await;
    }

    pub fn set_coordinator_id(&self, peer_id: String) {
        self.sessions.set_coordinator_id(peer_id.clone());
        self.turns.execution.set_peer_id(peer_id);
    }

    /// Share the local runtime fence with the cohosted execution runtime through composition.
    pub fn set_session_owner(&self, owner: talos_run_control::SessionOwner) {
        self.turns.set_session_owner(owner.clone());
        self.sessions.set_session_owner(owner);
    }

    /// Configure product scheduling independently of the local runtime fence.
    pub fn set_session_scan_scope(&self, scope: agent_protocol::SessionScanScope) {
        self.turns.set_session_scan_scope(scope);
    }

    pub fn background_scan_enabled(&self) -> bool {
        self.turns.background_scan_enabled()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn seed_waiting_marker(
        &self,
        identity: &talos_agent_api::AgentTurnRef,
        peer: &str,
    ) -> ServiceResult<()> {
        self.turns
            .execution
            .seed_waiting_marker(identity, peer)
            .await
    }

    #[cfg(test)]
    pub(crate) fn turns(&self) -> &Arc<TurnService> {
        &self.turns
    }

    #[cfg(test)]
    pub(crate) fn sessions(&self) -> &Arc<SessionService> {
        &self.sessions
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        nodes: impl Into<crate::NodeAccess>,
        session_store: Arc<dyn SessionStore>,
        project_store: Arc<dyn ProjectStore>,
        event_service: Arc<TimelineEventService>,
        base_config: TalosConfig,
        auth_service: Arc<dyn AuthService>,
        user_service: Arc<dyn UserService>,
    ) -> Self {
        Self::assemble(
            nodes,
            session_store,
            project_store,
            event_service,
            base_config,
            auth_service,
            user_service,
            crate::turn::ExecutionCapabilities::default(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_execution_capabilities(
        nodes: impl Into<crate::NodeAccess>,
        session_store: Arc<dyn SessionStore>,
        project_store: Arc<dyn ProjectStore>,
        event_service: Arc<TimelineEventService>,
        base_config: TalosConfig,
        auth_service: Arc<dyn AuthService>,
        user_service: Arc<dyn UserService>,
        capabilities: crate::turn::ExecutionCapabilities,
    ) -> Self {
        Self::assemble(
            nodes,
            session_store,
            project_store,
            event_service,
            base_config,
            auth_service,
            user_service,
            capabilities,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn assemble(
        nodes: impl Into<crate::NodeAccess>,
        session_store: Arc<dyn SessionStore>,
        project_store: Arc<dyn ProjectStore>,
        event_service: Arc<TimelineEventService>,
        base_config: TalosConfig,
        auth_service: Arc<dyn AuthService>,
        user_service: Arc<dyn UserService>,
        mut capabilities: crate::turn::ExecutionCapabilities,
    ) -> Self {
        if capabilities.session_gate.is_none() {
            capabilities.session_gate = Some(crate::turn::SessionGate::ephemeral());
        }
        let nodes = nodes.into();
        let sessions = Arc::new(SessionService::new(
            session_store.clone(),
            project_store.clone(),
            Some(nodes.clone()),
            &capabilities,
        ));
        let mut event_service = event_service;
        Arc::make_mut(&mut event_service).sessions = Some(sessions.clone());
        let execution_gate = nodes.admission_gates();
        let projects = Arc::new(ProjectService::new(project_store.clone()));
        let access = ResourceAccessService::with_services(
            sessions.clone(),
            projects,
            Some(nodes.clone()),
            &capabilities,
        );
        let execution_host = capabilities.host.clone();
        let execution = crate::turn::AgentExecutionDriver::new(
            capabilities,
            event_service.clone(),
            sessions.clone(),
        );
        if let Some(host) = execution_host {
            host.install_execution_driver(execution.clone());
        }
        let turns = TurnService::new(execution, execution_gate.clone()).shared();
        let _ = sessions.turns.set(Arc::downgrade(&turns));
        let files = Arc::new(FileGateway {
            limits: base_config.storage.files.limits.clone(),
            access: access.clone(),
        });
        Self {
            agent_metadata: None,
            file_preview_base_url: base_config.storage.files.preview_base_url.clone(),
            file_previews: Default::default(),
            management_host: Default::default(),
            native_jobs: Default::default(),
            oauth_relay_origin: base_config.cloud.agent_base_url.clone(),
            runtime_policy: talos_types::RuntimePolicy::SharedServer,
            oauth_routes: Arc::default(),
            oauth_capacity: Arc::new(tokio::sync::Semaphore::new(32)),
            desktop_ingress: Default::default(),
            desktop_routes: Default::default(),
            nodes: nodes.clone(),
            access,
            sessions: sessions.clone(),
            account: AccountService::new(
                auth_service,
                user_service,
                base_config.cloud.api_base_url.clone(),
            ),
            turns,
            events: TimelineSubscriptionService::new(event_service.clone()),
            #[cfg(test)]
            message_queue: crate::SessionMessageQueueService::new(10).unwrap(),
            #[cfg(test)]
            test_runtime: Default::default(),
            files,
            execution_gate,
        }
    }

    /// Product assembly fixes execution ownership and browser callback policy.
    pub fn with_runtime_policy(mut self, policy: talos_types::RuntimePolicy) -> Self {
        self.runtime_policy = policy;
        self.events
            .set_shared_home(policy == talos_types::RuntimePolicy::PersonalDesktop);
        self.access.set_runtime_policy(policy);
        Arc::make_mut(&mut self.files)
            .access
            .set_runtime_policy(policy);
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
        self.turns
            .run_session_maintenance(session_id, || async {
                let _execution_guard = self
                    .execution_gate
                    .for_key(talos_types::LOCAL_COMPUTER_ID)
                    .write_owned()
                    .await;
                let updated = self.access.patch_session(session, patch).await?;
                self.session_for_client(actor, self.sessions.session_info(&updated).await?)
                    .await
            })
            .await
    }

    pub async fn local_session_count(&self, actor: &Actor) -> ServiceResult<usize> {
        self.sessions.local_session_count(&actor.user_id).await
    }

    pub async fn list_sessions(
        &self,
        actor: &Actor,
        mut request: SessionListRequest,
    ) -> ServiceResult<talos_types::SessionListResponse> {
        if let Some(node) = request.node_id.take() {
            request.node_id = Some(self.resolve_computer_metadata_node(actor, &node).await?);
        }
        let mut sessions = Vec::new();
        for mut entry in self.access.list_sessions(actor, request).await? {
            entry.session = self.session_for_client(actor, entry.session).await?;
            sessions.push(entry);
        }
        Ok(talos_types::SessionListResponse { sessions })
    }

    /// Reads the authenticated user's Profile usage view.
    pub async fn read_profile(
        &self,
        actor: &Actor,
    ) -> ServiceResult<talos_types::ProfileReadResponse> {
        self.read_computer_profile(actor, talos_types::ProfileReadRequest::default())
            .await
    }

    pub async fn read_computer_profile(
        &self,
        actor: &Actor,
        request: talos_types::ProfileReadRequest,
    ) -> ServiceResult<talos_types::ProfileReadResponse> {
        let node = self
            .connect_selected_computer(
                actor,
                request
                    .node_id
                    .as_deref()
                    .unwrap_or(talos_types::LOCAL_COMPUTER_ID),
            )
            .await?;
        let environment = self.access.local_environment(actor, &node).await?;
        environment
            .read_profile(
                agent_protocol::EnvironmentContext {
                    user_id: actor.user_id.clone(),
                    username: actor.username.clone(),
                    workspace_id: None,
                },
                agent_protocol::ProfileRequest {},
            )
            .await
    }

    pub async fn get_session(&self, actor: &Actor, session_id: &str) -> ServiceResult<SessionInfo> {
        self.get_session_with_options(
            actor,
            talos_types::SessionGetRequest {
                passive: false,
                session_id: session_id.to_owned(),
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
        let info = self.sessions.session_info(&record).await?;
        self.session_for_client(actor, info).await
    }

    async fn ensure_session_execution_ready(&self, session: &SessionRecord) -> ServiceResult<()> {
        self.sessions.ensure_execution_supported(&session.id).await
    }

    pub async fn session_activity(
        &self,
        actor: &Actor,
        params: talos_types::SessionActivityParams,
    ) -> ServiceResult<talos_types::SessionActivityResponse> {
        let session = self
            .access
            .load_session_binding(actor, &params.session_id)
            .await?;
        self.ensure_session_execution_ready(&session).await?;
        let environment = self
            .access
            .local_environment(actor, talos_types::LOCAL_COMPUTER_ID)
            .await?;
        environment
            .session_activity(
                agent_protocol::EnvironmentContext {
                    user_id: self.sessions.workspace_user_id(&session).await?,
                    username: actor.username.clone(),
                    workspace_id: Some(session.workspace_id),
                },
                talos_types::SessionActivityRequest {
                    session_id: session.id,
                    provider_kind: session.provider_kind,
                    bound_agent_id: session.bound_agent_id,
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
        self.sessions.session_subagents(&root, request).await
    }

    pub async fn get_session_history(
        &self,
        actor: &Actor,
        request: talos_types::SessionHistoryRequest,
    ) -> ServiceResult<talos_agent_api::SessionHistoryResponse> {
        let events = self.history_reader(actor, &request.session_id).await?;
        SessionHistoryService::new(events.event_service().clone())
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
        let events = self.history_reader(actor, session_id).await?;
        events.event_service().read_active_turn(session_id).await
    }

    async fn submit_start_turn(
        &self,
        actor: &Actor,
        source: talos_types::talos::SessionSource,
        mut request: StartTurnRequest,
        idempotency_key: Option<String>,
    ) -> ServiceResult<StartTurnResponse> {
        TurnService::validate_start_turn_request(&request)?;
        if idempotency_key
            .as_deref()
            .is_some_and(|k| k.trim().is_empty())
        {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Idempotency-Key must not be empty",
            ));
        }
        if let Some(node) = request.node_id.take() {
            request.node_id = Some(self.connect_selected_computer(actor, &node).await?);
        }
        let session_id = request.session_id.clone();
        let existing_session = match self.access.load_session_binding(actor, &session_id).await {
            Ok(session) => {
                Self::validate_turn_binding(&session, &request)?;
                if let Some(agent_id) = session.bound_agent_id.as_deref() {
                    self.access
                        .ensure_active_agent_conversation(
                            actor,
                            agent_id,
                            &session.id,
                            session.provider_kind,
                        )
                        .await?;
                }
                Some(session)
            }
            Err(error) if error.is_code(talos_error::ErrorCode::ResourceNotFound) => None,
            Err(error) => return Err(error),
        };
        let (resolved_provider_kind, resolved_bound_agent_id) = match &existing_session {
            Some(session) => (session.provider_kind, session.bound_agent_id.clone()),
            None => {
                self.access
                    .resolve_new_session_ownership(
                        actor,
                        &session_id,
                        request.provider_kind,
                        request.node_id.as_deref(),
                        request.project_id.as_deref(),
                        request.current_directory.as_ref(),
                    )
                    .await?
            }
        };
        let prepared = self.turns.prepare_start_turn(
            &request,
            resolved_provider_kind,
            resolved_bound_agent_id.as_deref(),
            idempotency_key.as_deref(),
        )?;
        let _ownership = self.turns.pin_session(&session_id)?;
        let (session, creating_session) = match existing_session {
            Some(session) => (session, false),
            None => {
                let created = self
                    .access
                    .create_session(
                        actor,
                        CreateSessionRequest {
                            provider_kind: request.provider_kind,
                            node_id: request.node_id.clone(),
                            session_id: session_id.clone(),
                            source,
                            model_selection: request.model_selection.clone(),
                            user_permission_mode: request.user_permission_mode,
                            project_id: request.project_id.clone(),
                            current_directory: request.current_directory.clone(),
                        },
                    )
                    .await;
                match created {
                    Err(error)
                        if prepared.command.is_some()
                            && error.is_code(talos_error::ErrorCode::AlreadyExists) =>
                    {
                        let session = self.access.load_session_binding(actor, &session_id).await?;
                        Self::validate_turn_binding(&session, &request)?;
                        if let Some(agent_id) = session.bound_agent_id.as_deref() {
                            self.access
                                .ensure_active_agent_conversation(
                                    actor,
                                    agent_id,
                                    &session.id,
                                    session.provider_kind,
                                )
                                .await?;
                        }
                        (session, false)
                    }
                    result => (result?, true),
                }
            }
        };
        let session = if creating_session {
            session
        } else {
            self.connect_selected_computer(actor, talos_types::LOCAL_COMPUTER_ID)
                .await?;
            if let Some(reply) = self.turns.replay_start_turn(&session, &prepared).await? {
                return Ok(reply);
            }
            self.apply_start_turn_patch(session, &request).await?
        };
        let result = self
            .turns
            .submit_start_turn(session, request, prepared)
            .await;
        if let (true, Err(error)) = (creating_session, &result) {
            self.rollback_first_turn(&session_id, error).await;
        }
        result
    }

    async fn rollback_first_turn(&self, session_id: &str, error: &TalosError) {
        // A competing admission may have already persisted placement notices
        // even if it failed before a Turn was recorded and the Session is idle.
        if error.is_code(talos_error::ErrorCode::ActiveTurnRunning)
            || agent_protocol::AgentAdmissionUnconfirmed::contains(error)
            || crate::turn::PlacementAccepted::contains(error)
        {
            return;
        }
        if let Err(error) = self
            .turns
            .run_when_session_idle(session_id, || {
                self.sessions.discard_unstarted_session(session_id)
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

    fn validate_turn_binding(
        session: &SessionRecord,
        request: &StartTurnRequest,
    ) -> ServiceResult<()> {
        if request
            .provider_kind
            .is_some_and(|provider_kind| provider_kind != session.provider_kind)
        {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Session providerKind binding is immutable.",
            ));
        }
        if session.bound_agent_id.is_some()
            && (request.project_id.is_some() || request.current_directory.is_some())
        {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Dedicated Agent conversations do not bind a project or directory.",
            ));
        }
        if request
            .node_id
            .as_ref()
            .is_some_and(|id| id != talos_types::LOCAL_COMPUTER_ID)
        {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Session execution host binding is immutable",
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
        Ok(())
    }

    async fn apply_start_turn_patch(
        &self,
        binding: SessionRecord,
        request: &StartTurnRequest,
    ) -> ServiceResult<SessionRecord> {
        // Only a new submission needs settings from the local execution runtime.
        let session = self.sessions.resolve_settings(binding).await?;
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

        self.turns.settle_pending_if_idle(&session.id).await?;
        if patch == SessionPatch::default() {
            return Ok(session);
        }
        self.access.patch_session(session, patch).await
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

    async fn submit_retry(
        &self,
        actor: &Actor,
        session_id: &str,
        request: TurnRetryParams,
    ) -> ServiceResult<StartTurnResponse> {
        let session = self.access.load_session_binding(actor, session_id).await?;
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
        // A previous Clear may have committed on the execution runtime before the mapping advanced.
        let session = self.access.load_session_binding(actor, session_id).await?;
        self.ensure_session_execution_ready(&session).await?;
        let _ownership = self.turns.pin_session(session_id)?;
        self.turns
            .run_session_maintenance(session_id, || async {
                let _execution_guard = self
                    .execution_gate
                    .for_key(talos_types::LOCAL_COMPUTER_ID)
                    .write_owned()
                    .await;
                let cursor = self.turns.prepare_session_destruction(&session).await?;
                self.turns.clear_session(session, cursor).await
            })
            .await
    }

    pub async fn close_session(&self, actor: &Actor, session_id: &str) -> ServiceResult<()> {
        let session = self.access.load_session(actor, session_id).await?;
        let _ownership = self.turns.pin_session(session_id)?;
        self.turns
            .run_session_maintenance(session_id, || async {
                let _execution_guard = self
                    .execution_gate
                    .for_key(talos_types::LOCAL_COMPUTER_ID)
                    .write_owned()
                    .await;
                self.sessions.ensure_execution_supported(&session.id).await
            })
            .await
    }

    pub async fn submit_turn_input(
        &self,
        actor: &Actor,
        request: SubmitTurnInputRequest,
    ) -> ServiceResult<SubmitTurnInputResponse> {
        let identity = request.identity.clone();
        let session = self
            .access
            .load_session(actor, &identity.session_id)
            .await?;

        self.turns.submit_turn_input(session, request).await
    }
}

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;
