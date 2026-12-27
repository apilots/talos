//! Resolve execution inputs from the local execution runtime.
use super::SessionService;
use agent_protocol::{AgentSessionContext, EnvironmentContext, NodeEnvironment};
use std::path::PathBuf;
use std::sync::Arc;
use talos_error::{TalosError, TalosResult};
use talos_store::session::SessionBinding;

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
    pub(crate) async fn ensure_local_node_available(&self, node_id: &str) -> TalosResult<()> {
        if let Some(nodes) = &self.nodes {
            nodes.validate_environment_node(node_id).await?;
        } else if node_id != talos_types::LOCAL_COMPUTER_ID {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::ResourceNotFound,
                "Computer node was not found",
            ));
        }
        Ok(())
    }
    pub(crate) async fn ensure_local_environment_available(
        &self,
        node_id: &str,
        _user_id: &str,
    ) -> TalosResult<()> {
        self.ensure_local_node_available(node_id).await?;
        if self.environment.is_none() {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::ServiceUnavailable,
                "Execution runtime is unavailable",
            ));
        }
        Ok(())
    }

    pub(crate) async fn local_environment(
        &self,
        node_id: &str,
        user_id: &str,
    ) -> TalosResult<Arc<dyn NodeEnvironment>> {
        self.ensure_local_environment_available(node_id, user_id)
            .await?;
        self.environment.clone().ok_or_else(|| {
            talos_error::TalosError::new(
                talos_error::ErrorCode::ServiceUnavailable,
                "Execution runtime is unavailable",
            )
        })
    }
    /// A claimed Session keeps its original filesystem namespace independently of its owner.
    pub(crate) async fn workspace_user_id(&self, record: &SessionBinding) -> TalosResult<String> {
        Ok(self
            .session_store
            .get_workspace_user_id(&record.id)
            .await?
            .unwrap_or_else(|| record.user_id.clone()))
    }

    /// Forward saved ownership IDs only. History may outlive the Agent and its Workspace.
    pub(crate) async fn build_agent_session_context(
        &self,
        record: &SessionBinding,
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
            record.session_kind,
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
