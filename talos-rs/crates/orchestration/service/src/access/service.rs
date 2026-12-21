use std::path::PathBuf;
use std::sync::Arc;

use talos_coordinator::{AgentCoordinator, AgentSelectionParams};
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
    restrict_embedded: bool,
    nodes: Option<crate::ProductNodeAccess>,
    node_type: talos_types::NodeType,
}

/// Media-only access preserves NodeMedia grants without exposing product operations.
/// The inner environment never leaves this boundary and cannot create Session state.
pub(crate) struct DesktopWorkerEnvironment(Arc<dyn agent_protocol::WorkerEnvironment>);
impl DesktopWorkerEnvironment {
    pub(crate) async fn snapshot(
        &self,
        context: agent_protocol::WorkerEnvironmentContext,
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
        context: agent_protocol::WorkerEnvironmentContext,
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

    pub(crate) async fn ensure_product_config_access(&self, actor: &Actor) -> TalosResult<()> {
        if actor.user_id.trim().is_empty()
            || (self.node_type == talos_types::NodeType::Managed && actor.auth_disabled)
        {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::Unauthenticated,
                "Product configuration requires an authenticated actor.",
            ));
        }
        match self.node_type {
            talos_types::NodeType::Personal => self.ensure_worker_access(actor, "embedded").await,
            talos_types::NodeType::Managed => {
                if actor.role != talos_auth::UserRole::Admin {
                    return Err(talos_error::TalosError::authorization_denied());
                }
                Ok(())
            }
        }
    }

    pub(crate) fn with_services(
        coordinator: Arc<dyn AgentCoordinator>,
        sessions: Arc<SessionService>,
        projects: Arc<ProjectService>,
        restrict_embedded: bool,
        nodes: Option<crate::ProductNodeAccess>,
    ) -> Self {
        Self {
            coordinator,
            sessions,
            projects,
            restrict_embedded,
            nodes,
            node_type: talos_types::NodeType::Managed,
        }
    }

    pub(crate) fn set_node_type(&mut self, owner: talos_types::NodeType) {
        self.node_type = owner;
    }

    async fn ensure_product_node_access(&self, actor: &Actor, node_id: &str) -> TalosResult<()> {
        if node_id == "embedded" {
            return Ok(());
        }
        if self.node_type == talos_types::NodeType::Personal {
            return Err(TalosError::new(
                talos_error::ErrorCode::PermissionDenied,
                "Personal products operate only their embedded Worker.",
            ));
        }
        let Some(nodes) = &self.nodes else {
            return Err(TalosError::new(
                talos_error::ErrorCode::PermissionDenied,
                "This product has no registered Worker authority.",
            ));
        };
        if nodes.node_type(actor, node_id).await? != Some(talos_types::NodeType::Managed) {
            return Err(TalosError::new(
                talos_error::ErrorCode::PermissionDenied,
                "Personal Computer operations require its product API through Relay.",
            ));
        }
        nodes
            .ensure_execution_node_type(node_id, &actor.user_id, talos_types::NodeType::Managed)
            .await?;
        Ok(())
    }

    pub(crate) async fn ensure_worker_access(
        &self,
        actor: &Actor,
        node_id: &str,
    ) -> TalosResult<()> {
        if self.restrict_embedded
            && node_id == "embedded"
            && (actor.auth_disabled || actor.role != talos_auth::UserRole::Admin)
        {
            return Err(embedded_access_denied());
        }
        self.ensure_managed_node_access(actor, node_id).await
    }

    async fn ensure_managed_node_access(&self, actor: &Actor, node_id: &str) -> TalosResult<()> {
        self.ensure_product_node_access(actor, node_id).await?;
        if let Some(nodes) = &self.nodes {
            nodes.ensure_managed_node_access(actor, node_id).await?;
        }
        Ok(())
    }

    pub(crate) async fn create_session(
        &self,
        actor: &Actor,
        params: CreateSessionRequest,
    ) -> TalosResult<SessionRecord> {
        let project = match params.project_id.as_deref() {
            Some(id) => Some(self.ensure_project_access(actor, id).await?),
            None => None,
        };
        if let (Some(node_id), Some(project)) = (&params.node_id, &project) {
            if node_id != &project.execution_node_id {
                return Err(TalosError::new(
                    talos_error::ErrorCode::InvalidRequest,
                    "Project and requested Worker differ",
                ));
            }
        }
        let preferred = project
            .as_ref()
            .map(|project| project.execution_node_id.as_str())
            .or(params.node_id.as_deref());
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
        // A sleeping managed Computer cannot participate in placement. Project
        // authorization and binding compatibility must complete before waking it.
        let _activity = if let Some(nodes) = &self.nodes {
            let node = preferred.unwrap_or("embedded");
            self.ensure_worker_access(actor, node).await?;
            nodes.acquire_managed_worker(actor, node).await?
        } else {
            None
        };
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
            if !definition.system
                && execution_node_id == "embedded"
                && self.node_type == talos_types::NodeType::Managed
            {
                self.ensure_product_config_access(actor).await?;
            }
            if let Some(session_id) = &definition.conversation_session_id {
                if session_id != &params.session_id
                    || params.project_id.is_some()
                    || params.current_directory.is_some()
                {
                    return Err(TalosError::new(
                        talos_error::ErrorCode::InvalidRequest,
                        "Personal Agent requires its fixed conversation without a project binding.",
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
                execution_node_id,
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
        let query = SessionQuery {
            exclude_read_only: actor.request_origin
                == talos_auth::ProductRequestOrigin::RemoteProduct,
            tree_scope: talos_store::session::SessionTreeScope::Primary,
            user_id: Some(actor.user_id.clone()),
            provider: None,
            execution_node_id: request.node_id.or_else(|| actor.selected_computer.clone()),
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
    ) -> TalosResult<(Option<tokio::sync::OwnedRwLockReadGuard<()>>, SessionRecord)> {
        self.load_session_for_read(actor, session_id, false).await
    }

    pub(crate) async fn load_session_for_read(
        &self,
        actor: &Actor,
        session_id: &str,
        passive: bool,
    ) -> TalosResult<(Option<tokio::sync::OwnedRwLockReadGuard<()>>, SessionRecord)> {
        let record = self.load_session_binding(actor, session_id).await?;
        if !self.sessions.supports_worker_execution(session_id).await? {
            return Ok((None, record));
        }
        self.sessions.ensure_session_source(&record).await?;
        let admission = match &self.nodes {
            Some(nodes) if passive => {
                nodes
                    .acquire_running_managed_worker(actor, &record.execution_node_id)
                    .await?
            }
            Some(nodes) => {
                nodes
                    .acquire_managed_worker(actor, &record.execution_node_id)
                    .await?
            }
            None => None,
        };
        Ok((admission, self.sessions.resolve_settings(record).await?))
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
                || root.execution_node_id != record.execution_node_id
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
        if record.session_kind == talos_types::SessionKind::Talo {
            talos_auth::ensure_managed_worker_access(actor)?;
        }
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
        let projects = self
            .projects
            .list_projects(
                &actor.user_id,
                selected.or(actor.selected_computer.as_deref()),
            )
            .await?;
        let mut groups = std::collections::BTreeMap::new();
        let mut order = std::collections::HashMap::new();
        for (position, project) in projects.into_iter().enumerate() {
            order.insert(project.project_id.clone(), position);
            groups
                .entry(project.execution_node_id.clone())
                .or_insert_with(Vec::new)
                .push(project);
        }
        let mut result = Vec::new();
        for (node, bindings) in groups {
            let worker = self.worker_environment(actor, &node).await?;
            result.extend(
                self.projects
                    .list_details(
                        worker.as_ref(),
                        crate::access::worker_environment_context(actor),
                        bindings,
                    )
                    .await?,
            );
        }
        // Preserve the original binding order across Computers for equal creation times.
        result.sort_unstable_by_key(|p| (std::cmp::Reverse(p.created_at), order[&p.project_id]));
        Ok(result)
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
    ) -> TalosResult<DesktopWorkerEnvironment> {
        if node_id == "embedded" {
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
        Ok(DesktopWorkerEnvironment(
            self.coordinator
                .worker_environment(node_id, &actor.user_id)
                .await?,
        ))
    }

    pub(crate) async fn worker_environment(
        &self,
        actor: &Actor,
        node_id: &str,
    ) -> TalosResult<Arc<dyn agent_protocol::WorkerEnvironment>> {
        self.ensure_worker_access(actor, node_id).await?;
        self.coordinator
            .worker_environment(node_id, &actor.user_id)
            .await
    }

    async fn acquire_environment(
        &self,
        actor: &Actor,
        node: &str,
    ) -> TalosResult<(
        Option<tokio::sync::OwnedRwLockReadGuard<()>>,
        Arc<dyn agent_protocol::WorkerEnvironment>,
    )> {
        self.ensure_worker_access(actor, node).await?;
        let admission = match &self.nodes {
            Some(nodes) => nodes.acquire_managed_worker(actor, node).await?,
            None => None,
        };
        let worker = self
            .coordinator
            .worker_environment(node, &actor.user_id)
            .await?;
        Ok((admission, worker))
    }

    pub(crate) async fn create_project(
        &self,
        actor: &Actor,
        request: talos_types::ProjectCreateRequest,
    ) -> TalosResult<ProjectRecord> {
        let node_id = request.node_id.unwrap_or_else(|| "embedded".to_owned());
        let (_admission, worker) = self.acquire_environment(actor, &node_id).await?;
        let context = crate::access::worker_environment_context(actor);
        let directory = worker
            .validate_project_directory(context.clone(), request.directory)
            .await?;
        self.projects
            .create_project(worker.as_ref(), context, request.name, directory, node_id)
            .await
    }

    pub(crate) async fn resolve_project(
        &self,
        actor: &Actor,
        p: ProjectRecord,
        rename: Option<String>,
    ) -> TalosResult<ProjectRecord> {
        self.ensure_project_visibility(actor, &p)?;
        let (_admission, worker) = self
            .acquire_environment(actor, &p.execution_node_id)
            .await?;
        self.projects
            .details(
                worker.as_ref(),
                crate::access::worker_environment_context(actor),
                p,
                rename,
            )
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
        let node = &project.execution_node_id;
        let removed = match &self.nodes {
            Some(nodes)
                if self.node_type == talos_types::NodeType::Managed && node != "embedded" =>
            {
                nodes
                    .execution_node_permanently_removed(node, &project.user_id)
                    .await?
            }
            _ => false,
        };
        if removed {
            return self.projects.remove_binding(id).await;
        }
        let (_admission, worker) = self.acquire_environment(actor, node).await?;
        let context = crate::access::worker_environment_context(actor);
        worker
            .check_project_files(
                context.clone(),
                agent_protocol::managed_files::ManagedFileProject {
                    project_id: id.into(),
                },
            )
            .await?;
        self.projects
            .delete_project(worker.as_ref(), context, project)
            .await
    }

    fn ensure_session_visibility(&self, actor: &Actor, session: &SessionRecord) -> TalosResult<()> {
        if session.user_id == actor.user_id
            && actor.matches_selected_computer(&session.execution_node_id)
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
            && actor.matches_selected_computer(&project.execution_node_id)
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
        self.ensure_managed_node_access(actor, &project.execution_node_id)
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

pub(crate) fn embedded_access_denied() -> TalosError {
    TalosError::new(
        talos_error::ErrorCode::PermissionDenied,
        "The Server's embedded Worker requires an administrator.",
    )
}

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;
