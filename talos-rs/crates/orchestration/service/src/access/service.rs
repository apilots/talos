use std::path::PathBuf;
use std::sync::Arc;

use crate::coordinator::{AgentCoordinator, AgentSelectionParams};
use talos_error::{TalosError, TalosResult};
use talos_store::project::ProjectRecord;
use talos_store::session::{SessionQuery, SessionRecord};
use talos_types::{
    ModelSelection, ProjectPatch, SessionConf, SessionInfo, SessionListRequest, SessionPatch,
    UserPermissionMode,
};

use super::types::Actor;
use crate::project::ProjectService;
use crate::session::{CreateSessionParams, SessionService};

#[derive(Clone)]
pub(crate) struct ResourceAccessService {
    coordinator: Arc<dyn AgentCoordinator>,
    sessions: Arc<SessionService>,
    projects: Arc<ProjectService>,
    nodes: Option<crate::NodeAccess>,
    node_type: talos_types::NodeType,
}

/// Media-only access preserves NodeMedia grants without exposing product operations.
/// The inner environment never leaves this boundary and cannot create Session state.
pub(crate) struct DesktopMediaEnvironment(Arc<dyn agent_protocol::NodeEnvironment>);
impl DesktopMediaEnvironment {
    pub(crate) async fn snapshot(
        &self,
        context: agent_protocol::EnvironmentContext,
    ) -> TalosResult<talos_types::BrowserSnapshot> {
        self.0
            .browser(
                context,
                talos_types::BrowserRequest {
                    node_id: None,
                    operation: talos_types::BrowserOperation::Read,
                },
            )
            .await
    }
    pub(crate) async fn open(
        &self,
        context: agent_protocol::EnvironmentContext,
        request: talos_types::WorkerDesktopOpen,
    ) -> TalosResult<()> {
        self.0.desktop_open(context, request).await
    }
}

/// Request accepted by `TalosService` when a caller needs a session handle.
pub(crate) struct CreateSessionRequest {
    pub agent_id: Option<String>,
    pub node_id: Option<String>,
    pub session_id: String,
    pub source: talos_types::talos::SessionSource,
    pub model_selection: Option<ModelSelection>,
    pub user_permission_mode: Option<UserPermissionMode>,
    pub project_id: Option<String>,
    pub current_directory: Option<PathBuf>,
}

impl ResourceAccessService {
    pub(crate) fn coordinator(&self) -> &dyn AgentCoordinator {
        self.coordinator.as_ref()
    }

    pub(crate) fn with_services(
        coordinator: Arc<dyn AgentCoordinator>,
        sessions: Arc<SessionService>,
        projects: Arc<ProjectService>,
        nodes: Option<crate::NodeAccess>,
    ) -> Self {
        Self {
            coordinator,
            sessions,
            projects,
            nodes,
            node_type: talos_types::NodeType::Managed,
        }
    }

    pub(crate) fn set_node_type(&mut self, owner: talos_types::NodeType) {
        self.node_type = owner;
    }

    async fn ensure_product_node_access(&self, actor: &Actor, node_id: &str) -> TalosResult<()> {
        if node_id == talos_types::LOCAL_COMPUTER_ID {
            return Ok(());
        }
        if self.node_type == talos_types::NodeType::Personal {
            return Err(TalosError::new(
                talos_error::ErrorCode::PermissionDenied,
                "Personal products operate only their local Worker.",
            ));
        }
        let Some(nodes) = &self.nodes else {
            return Err(TalosError::new(
                talos_error::ErrorCode::PermissionDenied,
                "This product has no registered Worker authority.",
            ));
        };
        nodes
            .get_node(
                actor,
                talos_types::GetNodeRequest {
                    node_id: node_id.into(),
                },
            )
            .await?;
        Err(TalosError::new(
            talos_error::ErrorCode::PermissionDenied,
            "Remote Computer operations require its product API through Relay.",
        ))
    }

    pub(crate) async fn ensure_worker_access(
        &self,
        actor: &Actor,
        node_id: &str,
    ) -> TalosResult<()> {
        self.ensure_product_node_access(actor, node_id).await
    }

    pub(crate) async fn create_session(
        &self,
        actor: &Actor,
        params: CreateSessionRequest,
    ) -> TalosResult<SessionRecord> {
        let _project = match params.project_id.as_deref() {
            Some(id) => Some(self.ensure_project_access(actor, id).await?),
            None => None,
        };
        let preferred = params.node_id.as_deref();
        if params.agent_id.is_some() && preferred.is_none() {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "An explicit Agent requires its Computer binding.",
            ));
        }
        let explicit_agent = params.agent_id.is_some();
        let target_agent = match params.agent_id {
            Some(agent_id) => agent_id,
            None => {
                self.resolve_target_agent(&params.source, &actor.user_id)
                    .await?
            }
        };
        if self.nodes.is_some() {
            let node = preferred.unwrap_or(talos_types::LOCAL_COMPUTER_ID);
            self.ensure_worker_access(actor, node).await?;
        }
        let execution_node_id = self
            .coordinator
            .select_execution_node(&target_agent, &actor.user_id, preferred)
            .await?;
        if explicit_agent {
            let definition = self
                .worker_environment(actor, &execution_node_id)
                .await?
                .read_agent_definition(
                    crate::access::worker_environment_context(actor),
                    agent_protocol::AgentDefinitionReadParams {
                        agent_id: target_agent.clone(),
                    },
                )
                .await?;
            if let Some(session_id) = &definition.conversation_session_id {
                if session_id != &params.session_id
                    || params.project_id.is_some()
                    || params.current_directory.is_some()
                {
                    return Err(TalosError::new(
                        talos_error::ErrorCode::InvalidRequest,
                        "Agent requires its fixed conversation without a project binding.",
                    ));
                }
            }
            if !definition.enabled {
                return Err(TalosError::new(
                    talos_error::ErrorCode::Conflict,
                    "This Agent is disabled for new conversations.",
                ));
            }
        }
        let workspace = self
            .worker_environment(actor, &execution_node_id)
            .await?
            .workspace_info(crate::access::worker_environment_context(actor))
            .await?;
        self.sessions
            .create_session(CreateSessionParams {
                session_id: Some(params.session_id),
                source: params.source,
                user_id: actor.user_id.clone(),
                target_agent,
                model_selection: params.model_selection,
                conf: params
                    .user_permission_mode
                    .map(|user_permission_mode| SessionConf {
                        user_permission_mode: Some(user_permission_mode),
                        ..Default::default()
                    }),
                workspace_id: workspace.workspace_id,
                project_id: params.project_id,
                current_directory: params.current_directory,
            })
            .await
    }

    pub(crate) async fn list_sessions(
        &self,
        actor: &Actor,
        request: SessionListRequest,
    ) -> TalosResult<Vec<talos_types::SessionListEntry>> {
        if request
            .node_id
            .as_ref()
            .is_some_and(|id| id.trim().is_empty())
        {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Node ID cannot be empty",
            ));
        }
        if request.agent_id.is_some() && request.node_id.is_none() {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Agent Session filtering requires its Computer binding.",
            ));
        }
        if request
            .node_id
            .as_deref()
            .is_some_and(|node| !actor.matches_selected_computer(node))
        {
            return Ok(Vec::new());
        }
        let target_node = request.node_id.or_else(|| actor.selected_computer.clone());
        if target_node
            .as_deref()
            .is_some_and(|node| node != talos_types::LOCAL_COMPUTER_ID)
        {
            return Ok(Vec::new());
        }
        let query = SessionQuery {
            exclude_read_only: actor.request_origin.is_remote(),
            tree_scope: talos_store::session::SessionTreeScope::Primary,
            user_id: Some(actor.user_id.clone()),
            provider: None,
            agent_id: request.agent_id,
            project_id: request.project_id,
            limit: request.limit,
            offset: request.offset,
            ..SessionQuery::default()
        };
        self.sessions
            .list_sessions(query, request.include_agent_identity)
            .await
    }

    pub(crate) async fn load_session(
        &self,
        actor: &Actor,
        session_id: &str,
    ) -> TalosResult<SessionRecord> {
        let record = self.load_session_binding(actor, session_id).await?;
        if !self.sessions.supports_worker_execution(session_id).await? {
            return self.sessions.resolve_read_only_settings(record).await;
        }
        self.sessions.ensure_session_source(&record).await?;
        self.sessions.resolve_settings(record).await
    }

    pub(crate) async fn load_session_binding(
        &self,
        actor: &Actor,
        session_id: &str,
    ) -> TalosResult<SessionRecord> {
        let record = self.visible_record(actor, session_id).await?;
        if record.tree_root_session_id.is_some() {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                format!("session '{session_id}' is controlled by its parent agent"),
            ));
        }
        Ok(record)
    }

    /// Only timeline and history reads may observe a child. Resolve its persisted
    /// root independently of client input and apply the same actor checks to both.
    pub(crate) async fn load_history_session(
        &self,
        actor: &Actor,
        session_id: &str,
    ) -> TalosResult<SessionRecord> {
        let record = self.visible_record(actor, session_id).await?;
        if let Some(tree_root_session_id) = &record.tree_root_session_id {
            let root = self.visible_record(actor, tree_root_session_id).await?;
            if root.tree_root_session_id.is_some()
                || root.user_id != record.user_id
                || root.workspace_id != record.workspace_id
                || root.project_id != record.project_id
            {
                return Err(TalosError::authorization_denied());
            }
        }
        Ok(record)
    }

    async fn visible_record(&self, actor: &Actor, session_id: &str) -> TalosResult<SessionRecord> {
        let record = self
            .sessions
            .load_binding(session_id)
            .await?
            .ok_or_else(|| {
                TalosError::new(
                    talos_error::ErrorCode::ResourceNotFound,
                    format!("Session {session_id} was not found."),
                )
            })?;
        self.ensure_session_visibility(actor, &record)?;
        self.sessions
            .ensure_product_history_access(actor, session_id)
            .await?;
        Ok(record)
    }

    pub(crate) async fn patch_session(
        &self,
        session: SessionRecord,
        patch: SessionPatch,
    ) -> TalosResult<SessionRecord> {
        self.sessions
            .ensure_execution_supported(&session.id)
            .await?;
        let session_id = session.id.clone();
        self.sessions
            .patch_session(session, patch)
            .await?
            .ok_or_else(|| {
                TalosError::new(
                    talos_error::ErrorCode::ResourceNotFound,
                    format!("Session {session_id} was not found."),
                )
            })
    }

    pub(crate) async fn clear_session(
        &self,
        session: SessionRecord,
        expected_history_cursor: talos_types::SessionHistoryCursor,
    ) -> TalosResult<SessionInfo> {
        self.sessions
            .ensure_execution_product_binding(&session)
            .await?;
        let context = self.sessions.build_agent_session_context(&session).await?;
        self.coordinator
            .clear_session(context, expected_history_cursor)
            .await?;
        let record = self.sessions.resolve_settings(session).await?;
        self.sessions.session_info(&record).await
    }

    pub(crate) async fn close_session(&self, session: SessionRecord) -> TalosResult<()> {
        self.sessions
            .ensure_execution_supported(&session.id)
            .await?;
        let (context, expected_history_cursor) = self.sessions.ensure_worker_idle(&session).await?;
        self.coordinator
            .close_session(context, expected_history_cursor)
            .await?;
        Ok(())
    }

    pub(crate) async fn retire_session(
        &self,
        session: &SessionRecord,
        expected_history_cursor: talos_types::SessionHistoryCursor,
    ) -> TalosResult<()> {
        self.sessions
            .ensure_execution_product_binding(session)
            .await?;
        let context = self.sessions.build_agent_session_context(session).await?;
        self.coordinator
            .retire_session(context, expected_history_cursor)
            .await
    }

    pub(crate) async fn list_projects(
        &self,
        actor: &Actor,
        selected: Option<&str>,
    ) -> TalosResult<Vec<ProjectRecord>> {
        if selected.is_some_and(|node| !actor.matches_selected_computer(node)) {
            return Ok(Vec::new());
        }
        let target_node = selected.or(actor.selected_computer.as_deref());
        if let Some(node) = target_node {
            if node != talos_types::LOCAL_COMPUTER_ID {
                self.ensure_worker_access(actor, node).await?;
            }
        }
        let _worker = self
            .worker_environment(actor, talos_types::LOCAL_COMPUTER_ID)
            .await?;
        self.projects.list_projects(&actor.user_id).await
    }

    pub(crate) async fn get_project(
        &self,
        actor: &Actor,
        project_id: &str,
    ) -> TalosResult<ProjectRecord> {
        let project = self.get_project_record(project_id).await?;
        self.resolve_project(actor, project, None).await
    }

    /// Authorizes the original NodeMedia path independently of product ownership.
    /// This port supports snapshot validation and one ephemeral stream grant only.
    pub(crate) async fn desktop_environment(
        &self,
        actor: &Actor,
        node_id: &str,
    ) -> TalosResult<DesktopMediaEnvironment> {
        if node_id == talos_types::LOCAL_COMPUTER_ID {
            self.ensure_worker_access(actor, node_id).await?;
        } else {
            if self.node_type != talos_types::NodeType::Managed || actor.auth_disabled {
                return Err(TalosError::new(
                    talos_error::ErrorCode::PermissionDenied,
                    "Remote desktop admission requires the central Server.",
                ));
            }
            let nodes = self.nodes.as_ref().ok_or_else(|| {
                TalosError::new(
                    talos_error::ErrorCode::PermissionDenied,
                    "NodeMedia authority is unavailable.",
                )
            })?;
            nodes
                .get_node(
                    actor,
                    crate::GetNodeRequest {
                        node_id: node_id.into(),
                    },
                )
                .await?;
        }
        Ok(DesktopMediaEnvironment(
            self.coordinator
                .node_environment(node_id, &actor.user_id)
                .await?,
        ))
    }

    pub(crate) async fn worker_environment(
        &self,
        actor: &Actor,
        node_id: &str,
    ) -> TalosResult<Arc<dyn agent_protocol::NodeEnvironment>> {
        self.ensure_worker_access(actor, node_id).await?;
        self.coordinator
            .node_environment(node_id, &actor.user_id)
            .await
    }

    pub(crate) async fn create_project(
        &self,
        actor: &Actor,
        request: talos_types::ProjectCreateRequest,
    ) -> TalosResult<ProjectRecord> {
        let node_id = request
            .node_id
            .unwrap_or_else(|| talos_types::LOCAL_COMPUTER_ID.to_owned());
        let worker = self.worker_environment(actor, &node_id).await?;
        let context = crate::access::worker_environment_context(actor);
        let directory = worker
            .validate_project_directory(context.clone(), request.directory)
            .await?;
        self.projects
            .create_project(context, request.name, directory)
            .await
    }

    pub(crate) async fn resolve_project(
        &self,
        actor: &Actor,
        p: ProjectRecord,
        rename: Option<String>,
    ) -> TalosResult<ProjectRecord> {
        self.ensure_project_visibility(actor, &p)?;
        let _worker = self
            .worker_environment(actor, talos_types::LOCAL_COMPUTER_ID)
            .await?;
        self.projects
            .details(crate::access::worker_environment_context(actor), p, rename)
            .await
    }

    pub(crate) async fn patch_project(
        &self,
        actor: &Actor,
        project_id: &str,
        patch: ProjectPatch,
    ) -> TalosResult<ProjectRecord> {
        self.resolve_project(
            actor,
            self.get_project_record(project_id).await?,
            patch.name,
        )
        .await
    }

    pub(crate) async fn delete_project(&self, actor: &Actor, id: &str) -> TalosResult<()> {
        let project = self.get_project_record(id).await?;
        self.ensure_project_visibility(actor, &project)?;
        let _worker = self
            .worker_environment(actor, talos_types::LOCAL_COMPUTER_ID)
            .await?;
        let context = crate::access::worker_environment_context(actor);
        self.projects.delete_project(context, project).await
    }

    fn ensure_session_visibility(&self, actor: &Actor, session: &SessionRecord) -> TalosResult<()> {
        if session.user_id == actor.user_id
            && actor.matches_selected_computer(talos_types::LOCAL_COMPUTER_ID)
        {
            return Ok(());
        }
        Err(TalosError::new(
            talos_error::ErrorCode::ResourceNotFound,
            format!("Session {} was not found.", session.id),
        ))
    }

    fn ensure_project_visibility(&self, actor: &Actor, project: &ProjectRecord) -> TalosResult<()> {
        if project.user_id == actor.user_id
            && actor.matches_selected_computer(talos_types::LOCAL_COMPUTER_ID)
        {
            return Ok(());
        }
        Err(TalosError::new(
            talos_error::ErrorCode::ResourceNotFound,
            format!("Project {} was not found.", project.project_id),
        ))
    }

    pub(crate) async fn ensure_project_access(
        &self,
        actor: &Actor,
        project_id: &str,
    ) -> TalosResult<ProjectRecord> {
        let project = self.get_project_record(project_id).await?;
        self.ensure_project_visibility(actor, &project)?;
        self.ensure_product_node_access(actor, talos_types::LOCAL_COMPUTER_ID)
            .await?;
        Ok(project)
    }

    async fn get_project_record(&self, project_id: &str) -> TalosResult<ProjectRecord> {
        self.projects.get_project(project_id).await?.ok_or_else(|| {
            TalosError::new(
                talos_error::ErrorCode::ResourceNotFound,
                format!("Project {} was not found.", project_id),
            )
        })
    }

    async fn resolve_target_agent(
        &self,
        source: &talos_types::talos::SessionSource,
        user_id: &str,
    ) -> TalosResult<String> {
        self.coordinator
            .resolve_agent(AgentSelectionParams::for_session_source(
                source.clone(),
                user_id.to_string(),
            ))
            .await
    }
}

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;
