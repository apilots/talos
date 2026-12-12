//! Resolve execution inputs from the pinned Worker, including embedded execution.
use super::*;
use agent_protocol::{AgentSessionContext, WorkerEnvironment, WorkerEnvironmentContext};
use talos_types::{ModelInfo, ModelSelection, SessionKind};

impl SessionService {
    pub(super) fn environment_context(
        user_id: &str,
        workspace_id: Option<String>,
    ) -> WorkerEnvironmentContext {
        WorkerEnvironmentContext {
            user_id: user_id.to_owned(),
            username: None,
            workspace_id,
        }
    }
    pub(super) async fn authorize_worker(
        &self,
        node_id: &str,
        user_id: &str,
    ) -> TalosResult<SessionKind> {
        if node_id == "embedded"
            && self
                .embedded_admin_auth
                .as_ref()
                .is_some_and(|auth| !auth.has_verified_admin(user_id))
        {
            return Err(crate::access::embedded_access_denied());
        }
        if let Some(nodes) = &self.managed_nodes {
            return nodes.authorize_session_dispatch(user_id, node_id).await;
        }
        Ok(SessionKind::Standard)
    }
    pub(super) async fn worker_environment(
        &self,
        node_id: &str,
        user_id: &str,
    ) -> TalosResult<Arc<dyn WorkerEnvironment>> {
        self.authorize_worker(node_id, user_id).await?;
        self.coordinator.worker_environment(node_id, user_id).await
    }
    pub(super) async fn model_info_for_selection(
        &self,
        node_id: &str,
        user_id: &str,
        selection: &ModelSelection,
    ) -> TalosResult<ModelInfo> {
        let catalog = self
            .worker_environment(node_id, user_id)
            .await?
            .list_models(Self::environment_context(user_id, None))
            .await?;
        selection.resolve_in_catalog(catalog.models)
    }
    /// Forward saved IDs only. History may outlive the Agent and its Workspace.
    pub(crate) async fn build_agent_session_context(
        &self,
        record: &SessionRecord,
    ) -> TalosResult<AgentSessionContext> {
        if record.agent_id.trim().is_empty() {
            return Err(TalosError::internal("Session is missing its Agent binding"));
        }
        let namespace = self
            .session_store
            .get_workspace_user_id(&record.id)
            .await?
            .unwrap_or_else(|| record.user_id.clone());
        self.authorize_worker(&record.execution_node_id, &record.user_id)
            .await?;
        Ok(AgentSessionContext::from_saved_ids(
            record.agent_id.clone(),
            record.id.clone(),
            record.workspace_id.clone(),
            namespace,
        ))
    }
    pub(super) async fn normalize_current_directory(
        &self,
        node_id: &str,
        user_id: &str,
        directory: Option<PathBuf>,
    ) -> TalosResult<Option<PathBuf>> {
        match directory {
            None => Ok(None),
            Some(directory) => self
                .worker_environment(node_id, user_id)
                .await?
                .validate_project_directory(Self::environment_context(user_id, None), directory)
                .await
                .map(Some),
        }
    }
}
