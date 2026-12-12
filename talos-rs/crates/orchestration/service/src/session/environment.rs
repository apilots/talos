//! Resolve execution inputs from the pinned Worker, including embedded execution.
use super::*;
use agent_protocol::{AgentSessionContext, WorkerEnvironment, WorkerEnvironmentContext};
use talos_config::EffectiveWorkspace;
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
    pub(super) fn resolve_catalog_selection(
        catalog: talos_types::ModelListResponse,
        selection: &ModelSelection,
    ) -> TalosResult<Option<ModelInfo>> {
        // The Provider owns option semantics, which can change after selecting a model.
        let default = &catalog.default_model_selection;
        if default.agent_options.is_some() {
            if selection.agent_options.is_none()
                || selection.model_ref.provider != default.model_ref.provider
            {
                return Err(TalosError::new(
                    talos_error::ErrorCode::InvalidRequest,
                    "Model selection does not belong to the bound Agent Provider",
                ));
            }
            return Ok(None);
        }
        let model = catalog
            .models
            .into_iter()
            .find(|model| {
                model.provider == selection.model_ref.provider
                    && model.model.id == selection.model_ref.id
            })
            .ok_or_else(|| {
                TalosError::localized(talos_error::ErrorLocalization::ModelNotConfigured {
                    provider: selection.model_ref.provider.clone(),
                    model: selection.model_ref.id.clone(),
                })
            })?;
        selection.resolve_reasoning(&model)?;
        Ok(Some(model))
    }
    /// A claimed Session keeps its original filesystem namespace independently of its owner.
    pub(crate) async fn workspace_user_id(&self, record: &SessionRecord) -> TalosResult<String> {
        Ok(self
            .session_store
            .get_workspace_user_id(&record.id)
            .await?
            .unwrap_or_else(|| record.user_id.clone()))
    }

    /// Resolve only the saved Workspace ID. Never rebind to a changed Worker default.
    pub(crate) async fn build_agent_session_context(
        &self,
        record: &SessionRecord,
    ) -> TalosResult<AgentSessionContext> {
        if record.agent_id.trim().is_empty() {
            return Err(TalosError::internal("Session is missing its Agent binding"));
        }
        let namespace = self.workspace_user_id(record).await?;
        let workspace = self
            .worker_environment(&record.execution_node_id, &record.user_id)
            .await?
            .workspace_info(Self::environment_context(
                &namespace,
                Some(record.workspace_id.clone()),
            ))
            .await?;
        Ok(AgentSessionContext {
            definition: None,
            agent_id: record.agent_id.clone(),
            session_id: record.id.clone(),
            workspace: EffectiveWorkspace {
                workspace_id: workspace.workspace_id,
                user_id: namespace,
                root: workspace.user_workspace_dir.into(),
            },
        })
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
