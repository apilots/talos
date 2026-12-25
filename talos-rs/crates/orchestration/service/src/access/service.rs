use std::path::PathBuf;
use std::sync::Arc;

use talos_error::{TalosError, TalosResult};
use talos_store::project::ProjectRecord;
use talos_store::session::{SessionQuery, SessionRecord};
use talos_types::{
    ModelSelection, ProjectPatch, SessionConf, SessionListRequest, SessionPatch, UserPermissionMode,
};

use super::types::Actor;
use crate::project::ProjectService;
use crate::sessions::{CreateSessionParams, SessionService};

#[derive(Clone)]
pub(crate) struct ResourceAccessService {
    sessions: Arc<SessionService>,
    projects: Arc<ProjectService>,
    nodes: Option<crate::NodeAccess>,
    harnesses: Option<crate::agents::InstanceHarnesses>,
    management_targets: Option<Arc<std::collections::HashSet<talos_agent::ProviderInstanceKey>>>,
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

/// Request accepted by `TalosService` when a caller needs a session handle.
pub(crate) struct CreateSessionRequest {
    pub provider_kind: Option<talos_types::AgentProviderKind>,
    pub node_id: Option<String>,
    pub session_id: String,
    pub source: talos_types::talos::SessionSource,
    pub model_selection: Option<ModelSelection>,
    pub user_permission_mode: Option<UserPermissionMode>,
    pub project_id: Option<String>,
    pub current_directory: Option<PathBuf>,
}

impl ResourceAccessService {
    pub(crate) fn with_services(
        sessions: Arc<SessionService>,
        projects: Arc<ProjectService>,
        nodes: Option<crate::NodeAccess>,
        capabilities: &crate::turns::ExecutionCapabilities,
    ) -> Self {
        Self {
            sessions,
            projects,
            nodes,
            harnesses: capabilities.harnesses().cloned(),
            management_targets: capabilities.management_targets().cloned(),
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

    pub(crate) async fn resolve_new_session_ownership(
        &self,
        actor: &Actor,
        session_id: &str,
        requested_provider_kind: Option<talos_types::AgentProviderKind>,
        node_id: Option<&str>,
        project_id: Option<&str>,
        current_directory: Option<&PathBuf>,
    ) -> TalosResult<(talos_types::AgentProviderKind, Option<String>)> {
        if let Some((agent_id, retired)) = self.sessions.find_agent_conversation(session_id).await?
        {
            return self
                .validate_reserved_agent_creation(
                    actor,
                    &agent_id,
                    retired,
                    session_id,
                    requested_provider_kind,
                    node_id,
                    project_id,
                    current_directory,
                )
                .await;
        }
        if let Ok(environment) = self
            .local_environment(actor, talos_types::LOCAL_COMPUTER_ID)
            .await
        {
            match environment
                .list_agent_definitions(crate::access::environment_context(actor))
                .await
            {
                Ok(list) => {
                    if let Some(definition) = list
                        .data
                        .into_iter()
                        .find(|item| item.conversation_session_id.as_deref() == Some(session_id))
                    {
                        return self
                            .validate_reserved_agent_creation(
                                actor,
                                &definition.agent_id,
                                false,
                                session_id,
                                requested_provider_kind,
                                node_id,
                                project_id,
                                current_directory,
                            )
                            .await;
                    }
                }
                Err(error) if error.is_code(talos_error::ErrorCode::ServiceUnavailable) => {}
                Err(error) => return Err(error),
            }
        }
        let Some(provider_kind) = requested_provider_kind else {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Selecting a providerKind is required to create a Session.",
            ));
        };
        Ok((provider_kind, None))
    }

    #[allow(clippy::too_many_arguments)]
    async fn validate_reserved_agent_creation(
        &self,
        actor: &Actor,
        agent_id: &str,
        retired: bool,
        session_id: &str,
        requested_provider_kind: Option<talos_types::AgentProviderKind>,
        node_id: Option<&str>,
        project_id: Option<&str>,
        current_directory: Option<&PathBuf>,
    ) -> TalosResult<(talos_types::AgentProviderKind, Option<String>)> {
        if requested_provider_kind.is_some() {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Session ID is reserved for a dedicated Agent conversation.",
            ));
        }
        if retired {
            return Err(TalosError::new(
                talos_error::ErrorCode::Conflict,
                "This Agent has been retired and cannot start new conversations.",
            ));
        }
        if project_id.is_some() || current_directory.is_some() {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Agent requires its fixed conversation without a project binding.",
            ));
        }
        if node_id.is_none() {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "An explicit Agent requires its Computer binding.",
            ));
        }
        if self.nodes.is_some() {
            self.ensure_local_access(actor, node_id.unwrap_or(talos_types::LOCAL_COMPUTER_ID))
                .await?;
        }
        let environment = self
            .local_environment(actor, talos_types::LOCAL_COMPUTER_ID)
            .await?;
        let definition = environment
            .read_agent_definition(
                crate::access::environment_context(actor),
                agent_protocol::AgentDefinitionReadParams {
                    agent_id: agent_id.to_owned(),
                },
            )
            .await?;
        if definition.conversation_session_id.as_deref() != Some(session_id) {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Agent requires its fixed conversation.",
            ));
        }
        if !definition.enabled {
            return Err(TalosError::new(
                talos_error::ErrorCode::Conflict,
                "This Agent is disabled for new conversations.",
            ));
        }
        Ok((definition.provider_kind, Some(definition.agent_id)))
    }

    pub(crate) async fn ensure_active_agent_conversation(
        &self,
        actor: &Actor,
        agent_id: &str,
        session_id: &str,
        provider_kind: talos_types::AgentProviderKind,
    ) -> TalosResult<()> {
        if let Some((owner_id, retired)) = self.sessions.find_agent_conversation(session_id).await?
        {
            if retired || owner_id != agent_id {
                return Err(TalosError::new(
                    talos_error::ErrorCode::Conflict,
                    "This Agent is retired or unavailable for new Turns.",
                ));
            }
        }
        let environment = self
            .local_environment(actor, talos_types::LOCAL_COMPUTER_ID)
            .await?;
        let definition = environment
            .read_agent_definition(
                crate::access::environment_context(actor),
                agent_protocol::AgentDefinitionReadParams {
                    agent_id: agent_id.to_owned(),
                },
            )
            .await?;
        if !definition.enabled {
            return Err(TalosError::new(
                talos_error::ErrorCode::Conflict,
                "This Agent is disabled for new conversations.",
            ));
        }
        if definition.provider_kind != provider_kind
            || definition.conversation_session_id.as_deref() != Some(session_id)
        {
            return Err(TalosError::new(
                talos_error::ErrorCode::Conflict,
                "Agent conversation binding is no longer valid.",
            ));
        }
        Ok(())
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
        if self.nodes.is_some() {
            let node = preferred.unwrap_or(talos_types::LOCAL_COMPUTER_ID);
            self.ensure_local_access(actor, node).await?;
        }
        let (provider_kind, bound_agent_id) = self
            .resolve_new_session_ownership(
                actor,
                &params.session_id,
                params.provider_kind,
                preferred,
                params.project_id.as_deref(),
                params.current_directory.as_ref(),
            )
            .await?;
        self.ensure_new_session_eligible(
            actor,
            provider_kind,
            bound_agent_id.as_deref(),
            preferred,
        )
        .await?;
        let environment = self
            .local_environment(actor, talos_types::LOCAL_COMPUTER_ID)
            .await?;
        let workspace = environment
            .workspace_info(crate::access::environment_context(actor))
            .await?;
        self.sessions
            .create_session(CreateSessionParams {
                session_id: Some(params.session_id),
                source: params.source,
                user_id: actor.user_id.clone(),
                provider_kind,
                bound_agent_id,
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
        let query = SessionQuery {
            exclude_read_only: actor.request_origin.is_remote(),
            tree_scope: talos_store::session::SessionTreeScope::Primary,
            user_id: Some(actor.user_id.clone()),
            provider_kind: request.provider_kind,
            bound_agent_id: request.bound_agent_id,
            project_id: request.project_id,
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
        let record = self.load_session_binding(actor, session_id).await?;
        if !self.sessions.supports_execution(session_id).await? {
            return self.sessions.resolve_read_only_settings(record).await;
        }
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
    ) -> TalosResult<crate::sessions::PatchedSession> {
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

    pub(crate) async fn ensure_new_session_eligible(
        &self,
        actor: &Actor,
        provider_kind: talos_types::AgentProviderKind,
        bound_agent_id: Option<&str>,
        target_node_id: Option<&str>,
    ) -> TalosResult<()> {
        if let Some(nodes) = &self.nodes {
            if let Some(node_id) = target_node_id {
                nodes.validate_environment_node(node_id).await?;
            } else {
                nodes.ensure_local_computer_available().await?;
            }
        }
        match bound_agent_id {
            None => {
                let key = talos_agent::ProviderInstanceKey::Shared(provider_kind);
                if let Some(targets) = &self.management_targets {
                    if !targets.contains(&key) {
                        return Err(TalosError::new(
                            talos_error::ErrorCode::ProviderUnavailable,
                            format!("Provider '{provider_kind}' is unavailable on this Computer."),
                        ));
                    }
                    Ok(())
                } else if let Some(harnesses) = &self.harnesses {
                    harnesses.harness(&key).map(drop)
                } else {
                    Err(TalosError::new(
                        talos_error::ErrorCode::ServiceUnavailable,
                        "Execution runtime is unavailable",
                    ))
                }
            }
            Some(agent_id) => {
                if agent_id.trim().is_empty() {
                    return Err(TalosError::new(
                        talos_error::ErrorCode::InvalidRequest,
                        "Agent ID cannot be empty",
                    ));
                }
                if self.harnesses.is_none() && self.management_targets.is_none() {
                    return Err(TalosError::new(
                        talos_error::ErrorCode::ServiceUnavailable,
                        "Execution runtime is unavailable",
                    ));
                }
                let environment = self
                    .local_environment(actor, talos_types::LOCAL_COMPUTER_ID)
                    .await?;
                let info = environment
                    .read_agent_definition(
                        crate::access::environment_context(actor),
                        agent_protocol::AgentDefinitionReadParams {
                            agent_id: agent_id.to_owned(),
                        },
                    )
                    .await?;
                if info.provider_kind != provider_kind {
                    return Err(TalosError::new(
                        talos_error::ErrorCode::PermissionDenied,
                        "Agent Session binding does not match request",
                    ));
                }
                if !info.enabled {
                    return Err(TalosError::new(
                        talos_error::ErrorCode::Conflict,
                        "This Agent is disabled for new conversations.",
                    ));
                }
                if !info.provider_available {
                    return Err(TalosError::new(
                        talos_error::ErrorCode::ProviderUnavailable,
                        "Agent Provider is unavailable on this Computer.",
                    ));
                }
                Ok(())
            }
        }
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

    pub(crate) async fn create_project(
        &self,
        actor: &Actor,
        request: talos_types::ProjectCreateRequest,
    ) -> TalosResult<ProjectRecord> {
        let node_id = request
            .node_id
            .unwrap_or_else(|| talos_types::LOCAL_COMPUTER_ID.to_owned());
        let environment = self.local_environment(actor, &node_id).await?;
        let context = crate::access::environment_context(actor);
        let directory = environment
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
        self.ensure_local_environment_access(actor).await?;
        self.projects
            .details(crate::access::environment_context(actor), p, rename)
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
        self.ensure_local_environment_access(actor).await?;
        let context = crate::access::environment_context(actor);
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
