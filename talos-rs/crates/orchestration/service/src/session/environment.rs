//! Resolve execution inputs from the pinned Worker, including embedded execution.
use super::*;
use agent_protocol::{AgentSessionContext, WorkerEnvironment, WorkerEnvironmentContext};
use talos_types::{
    AgentConfigValue, AgentProviderKind, ModelInfo, ModelSelection, ReasoningReset, SessionKind,
};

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
        agent_id: &str,
        catalog: talos_types::ModelListResponse,
        selection: &ModelSelection,
    ) -> TalosResult<Option<ModelInfo>> {
        // Native runtime options are ultimately applied and validated by the Provider.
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
            if AgentProviderKind::is_session_agent_id(agent_id) {
                let invalid =
                    |message| TalosError::new(talos_error::ErrorCode::InvalidRequest, message);
                if catalog.models.is_empty() {
                    if selection.model_ref != default.model_ref
                        || selection.reasoning_effort != default.reasoning_effort
                    {
                        return Err(invalid(
                            "Agent Provider only exposes its default model selection",
                        ));
                    }
                } else {
                    let model = catalog
                        .models
                        .iter()
                        .find(|model| {
                            model.provider == selection.model_ref.provider
                                && model.model.id == selection.model_ref.id
                        })
                        .ok_or_else(|| invalid("Model unavailable for this Agent Provider"))?;
                    if selection.reasoning_effort.is_none()
                        && model.reasoning_reset == Some(ReasoningReset::Required)
                        && !catalog.agent_options.iter().any(|option| {
                            option.category.as_deref() == Some("thought_level")
                                && matches!(
                                    selection.agent_options.as_ref().and_then(|values| values.get(&option.id)),
                                    Some(AgentConfigValue::Id(value))
                                        if option.choices.iter().any(|choice| choice.value == *value)
                                )
                        })
                    {
                        return Err(invalid("This model requires a reasoning effort"));
                    }
                    model
                        .model
                        .validate_reasoning_effort(selection.reasoning_effort)?;
                }
            }
            return Ok(None);
        }
        selection.resolve_in_catalog(catalog.models).map(Some)
    }
    /// A claimed Session keeps its original filesystem namespace independently of its owner.
    pub(crate) async fn workspace_user_id(&self, record: &SessionRecord) -> TalosResult<String> {
        Ok(self
            .session_store
            .get_workspace_user_id(&record.id)
            .await?
            .unwrap_or_else(|| record.user_id.clone()))
    }

    /// Forward saved IDs only. History may outlive the Agent and its Workspace.
    pub(crate) async fn build_agent_session_context(
        &self,
        record: &SessionRecord,
    ) -> TalosResult<AgentSessionContext> {
        if record.agent_id.trim().is_empty() {
            return Err(TalosError::internal("Session is missing its Agent binding"));
        }
        let namespace = self.workspace_user_id(record).await?;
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
