//! Resolve execution inputs from the local execution runtime.
use super::*;
use agent_protocol::{AgentSessionContext, EnvironmentContext, NodeEnvironment};

impl SessionService {
    pub(crate) fn environment_context(
        user_id: &str,
        workspace_id: Option<String>,
    ) -> EnvironmentContext {
        EnvironmentContext {
            user_id: user_id.to_owned(),
            username: None,
            workspace_id,
        }
    }
    pub(crate) async fn local_environment(
        &self,
        node_id: &str,
        user_id: &str,
    ) -> TalosResult<Arc<dyn NodeEnvironment>> {
        self.coordinator.local_environment(node_id, user_id).await
    }
    /// A claimed Session keeps its original filesystem namespace independently of its owner.
    pub(crate) async fn workspace_user_id(&self, record: &SessionRecord) -> TalosResult<String> {
        Ok(self
            .session_store
            .get_workspace_user_id(&record.id)
            .await?
            .unwrap_or_else(|| record.user_id.clone()))
    }

    /// Forward saved ownership IDs only. History may outlive the Agent and its Workspace.
    pub(crate) async fn build_agent_session_context(
        &self,
        record: &SessionRecord,
    ) -> TalosResult<AgentSessionContext> {
        if record
            .bound_agent_id
            .as_deref()
            .is_some_and(|agent_id| agent_id.trim().is_empty())
        {
            return Err(TalosError::internal("Session is missing its Agent binding"));
        }
        let namespace = self.workspace_user_id(record).await?;
        Ok(AgentSessionContext::from_saved_ids(
            record.provider_kind,
            record.bound_agent_id.clone(),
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
                .local_environment(node_id, user_id)
                .await?
                .validate_project_directory(Self::environment_context(user_id, None), directory)
                .await
                .map(Some),
        }
    }
}
