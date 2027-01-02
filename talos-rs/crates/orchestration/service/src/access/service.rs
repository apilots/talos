use std::sync::Arc;

use talos_error::{TalosError, TalosResult};
use talos_store::project::{ProjectRecord, ProjectStore};
use talos_store::session::{SessionBinding, SessionQuery, SessionRecord, SessionTreeScope};
use talos_types::{SessionKind, SessionListRequest, SessionTreeIdentity};

use super::types::Actor;
use crate::sessions::SessionService;

#[derive(Clone)]
pub(crate) struct ResourceAccessService {
    sessions: Arc<SessionService>,
    projects: Arc<dyn ProjectStore>,
    nodes: Option<crate::NodeAccess>,
    runtime_policy: talos_types::RuntimePolicy,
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
        request: talos_types::DesktopSessionOpen,
    ) -> TalosResult<()> {
        self.0.desktop_open(context, request).await
    }
}

impl ResourceAccessService {
    pub(crate) fn with_services(
        sessions: Arc<SessionService>,
        projects: Arc<dyn ProjectStore>,
        nodes: Option<crate::NodeAccess>,
    ) -> Self {
        Self {
            sessions,
            projects,
            nodes,
            runtime_policy: talos_types::RuntimePolicy::SharedServer,
        }
    }

    pub(crate) fn set_runtime_policy(&mut self, policy: talos_types::RuntimePolicy) {
        self.runtime_policy = policy;
    }

    pub(crate) async fn ensure_local_access(
        &self,
        actor: &Actor,
        node_id: &str,
    ) -> TalosResult<()> {
        if node_id == talos_types::LOCAL_COMPUTER_ID {
            return Ok(());
        }
        if self.runtime_policy == talos_types::RuntimePolicy::PersonalDesktop {
            return Err(TalosError::new(
                talos_error::ErrorCode::PermissionDenied,
                "Personal products operate only their local Computer.",
            ));
        }
        let Some(nodes) = &self.nodes else {
            return Err(TalosError::new(
                talos_error::ErrorCode::PermissionDenied,
                "This product has no registered Computer authority.",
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
        match (request.kind, request.bound_agent_id.as_deref()) {
            (Some(SessionKind::Standard), Some(_)) => {
                return Err(TalosError::new(
                    talos_error::ErrorCode::InvalidRequest,
                    "Standard Sessions have no Agent binding.",
                ));
            }
            (Some(SessionKind::Primary | SessionKind::Work), id)
                if id.is_none_or(|id| id.trim().is_empty()) =>
            {
                return Err(TalosError::new(
                    talos_error::ErrorCode::InvalidRequest,
                    "Primary and Work lists require an Agent binding.",
                ));
            }
            _ => {}
        }
        if request.bound_agent_id.is_some() && request.node_id.is_none() {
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
        let work = request.kind == Some(SessionKind::Work);
        let query = SessionQuery {
            exclude_read_only: actor.request_origin.is_remote() && !work,
            tree_scope: if work {
                SessionTreeScope::Work
            } else {
                SessionTreeScope::Primary
            },
            user_id: Some(actor.user_id.clone()),
            provider_kind: request.provider_kind,
            bound_agent_id: request.bound_agent_id,
            project_id: request.project_id,
            pinned: request.pinned,
            without_project: request.without_project.unwrap_or_default(),
            after: request
                .after
                .as_deref()
                .map(crate::sessions::SessionService::parse_session_cursor)
                .transpose()?,
            limit: request.limit,
            offset: request.offset,
            ..SessionQuery::default()
        };
        self.sessions.list_sessions(query).await
    }

    pub(crate) async fn load_session(
        &self,
        actor: &Actor,
        session_id: &str,
    ) -> TalosResult<SessionRecord> {
        let binding = self.load_session_binding(actor, session_id).await?;
        let record = self.sessions.resolve_settings(binding).await?;
        if !self.sessions.supports_execution(session_id).await? {
            return self.sessions.resolve_read_only_settings(record).await;
        }
        Ok(record)
    }

    pub(crate) async fn load_session_binding(
        &self,
        actor: &Actor,
        session_id: &str,
    ) -> TalosResult<SessionBinding> {
        let record = self.load_root_binding(actor, session_id).await?;
        if record.session_kind == SessionKind::Work {
            return Err(TalosError::authorization_denied());
        }
        Ok(record)
    }

    /// Also admits private Work roots for an exact pending action or an
    /// internally resolved cancellation. Never select a new execution this way.
    pub(crate) async fn load_root_binding(
        &self,
        actor: &Actor,
        session_id: &str,
    ) -> TalosResult<SessionBinding> {
        let record = self.visible_binding(actor, session_id).await?;
        if record.tree_root_session_id.is_some() {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                format!("session '{session_id}' is controlled by its parent agent"),
            ));
        }
        Ok(record)
    }

    pub(crate) async fn load_history_session(
        &self,
        actor: &Actor,
        session_id: &str,
    ) -> TalosResult<SessionBinding> {
        let record = self.load_observation_binding(actor, session_id).await?;
        if record.session_kind == SessionKind::Work {
            return Err(TalosError::authorization_denied());
        }
        Ok(record)
    }

    /// Includes private Work only for the redacted active Turn snapshot.
    /// Validate child and root against the same actor and workspace.
    pub(crate) async fn load_observation_binding(
        &self,
        actor: &Actor,
        session_id: &str,
    ) -> TalosResult<SessionBinding> {
        Ok(self.observed_session(actor, session_id).await?.0)
    }

    pub(crate) async fn observed_session(
        &self,
        actor: &Actor,
        session_id: &str,
    ) -> TalosResult<(SessionBinding, SessionTreeIdentity)> {
        let record = self.visible_binding(actor, session_id).await?;
        let mut identity = SessionTreeIdentity::Primary;
        if let Some(tree_root_session_id) = &record.tree_root_session_id {
            let root = self.visible_binding(actor, tree_root_session_id).await?;
            if root.tree_root_session_id.is_some()
                || root.user_id != record.user_id
                || root.workspace_id != record.workspace_id
                || root.project_id != record.project_id
            {
                return Err(TalosError::authorization_denied());
            }
            if let Some(store) = &self.sessions.execution_store {
                identity = store.tree_identity(session_id).await?;
                if identity
                    .tree_root_session_id()
                    .is_some_and(|id| id != root.id)
                {
                    return Err(TalosError::authorization_denied());
                }
            }
        }
        Ok((record, identity))
    }

    /// Authorize only an owner-controlled Side in the current root generation.
    pub(crate) async fn owned_side_binding(
        &self,
        actor: &Actor,
        session_id: &str,
    ) -> TalosResult<(SessionBinding, SessionTreeIdentity)> {
        let (record, identity) = self.observed_session(actor, session_id).await?;
        let root_id = record
            .tree_root_session_id
            .as_deref()
            .ok_or_else(TalosError::authorization_denied)?;
        let root = self.visible_binding(actor, root_id).await?;
        if root.tree_root_session_id.is_some()
            || root.session_kind != SessionKind::Standard
            || root.provider_kind != talos_types::AgentProviderKind::Kernel
            || root.bound_agent_id.is_some()
            || record.session_kind != SessionKind::Standard
            || record.provider_kind != talos_types::AgentProviderKind::Kernel
            || record.bound_agent_id.is_some()
            || identity.tree_root_session_id() != Some(root_id)
            || identity.side().is_none()
            || !matches!(&identity, SessionTreeIdentity::Subagent { path, parent, .. }
                if path.depth() == 1 && parent.session_id == root_id)
        {
            return Err(TalosError::authorization_denied());
        }
        Ok((record, identity))
    }

    async fn visible_binding(
        &self,
        actor: &Actor,
        session_id: &str,
    ) -> TalosResult<SessionBinding> {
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
                self.ensure_local_access(actor, node).await?;
            }
        }
        self.ensure_local_environment_access(actor).await?;
        self.projects.list_projects(&actor.user_id).await
    }

    /// Authorizes the original NodeMedia path independently of product ownership.
    /// This port supports snapshot validation and one ephemeral stream grant only.
    pub(crate) async fn desktop_environment(
        &self,
        actor: &Actor,
        node_id: &str,
    ) -> TalosResult<DesktopMediaEnvironment> {
        if node_id == talos_types::LOCAL_COMPUTER_ID {
            self.ensure_local_access(actor, node_id).await?;
        } else {
            if self.runtime_policy != talos_types::RuntimePolicy::SharedServer
                || actor.auth_disabled
            {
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
            self.sessions
                .local_environment(node_id, &actor.user_id)
                .await?,
        ))
    }

    pub(crate) async fn local_environment(
        &self,
        actor: &Actor,
        node_id: &str,
    ) -> TalosResult<Arc<dyn agent_protocol::NodeEnvironment>> {
        self.ensure_local_access(actor, node_id).await?;
        self.sessions
            .local_environment(node_id, &actor.user_id)
            .await
    }

    async fn ensure_local_environment_access(&self, actor: &Actor) -> TalosResult<()> {
        self.ensure_local_access(actor, talos_types::LOCAL_COMPUTER_ID)
            .await?;
        self.sessions
            .ensure_local_environment_available(talos_types::LOCAL_COMPUTER_ID, &actor.user_id)
            .await
    }

    fn ensure_session_visibility(
        &self,
        actor: &Actor,
        session: &SessionBinding,
    ) -> TalosResult<()> {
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
        self.ensure_local_environment_access(actor).await?;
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
}

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;
