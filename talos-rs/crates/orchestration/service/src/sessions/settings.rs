//! Transfer executable settings to the authorized Computer. The Server retains placement.
use super::SessionService;
use agent_protocol::SessionSettings;
use talos_error::{TalosError, TalosResult};
use talos_store::session::{SessionBinding, SessionRecord};
use talos_types::DEFAULT_SESSION_TITLE;

pub(super) fn settings(record: &SessionRecord) -> TalosResult<SessionSettings> {
    Ok(SessionSettings {
        model_selection: record.conf.model_selection.clone(),
        permission_mode: record.conf.user_permission_mode,
        current_directory: record
            .current_directory
            .as_deref()
            .map(|p| {
                p.to_str()
                    .map(str::to_owned)
                    .ok_or_else(|| TalosError::internal("Invalid Session directory."))
            })
            .transpose()?,
        environment: record.environment.clone(),
    })
}

impl SessionService {
    pub(crate) async fn session_model_catalog(
        &self,
        record: &SessionRecord,
    ) -> TalosResult<talos_types::ModelListResponse> {
        let params = agent_protocol::ModelListParams {
            provider_kind: record
                .bound_agent_id
                .is_none()
                .then_some(record.provider_kind),
            agent_id: record.bound_agent_id.clone(),
            refresh: false,
            prewarm: None,
        };
        self.local_environment(talos_types::LOCAL_COMPUTER_ID, &record.user_id)
            .await?
            .list_models(
                Self::environment_context(&record.user_id, Some(record.workspace_id.clone())),
                params,
            )
            .await
    }

    pub(crate) async fn load_binding(&self, id: &str) -> TalosResult<Option<SessionBinding>> {
        self.session_store.get_session_record(id).await
    }

    pub(crate) async fn resolve_settings(
        &self,
        binding: SessionBinding,
    ) -> TalosResult<SessionRecord> {
        let record = self.load_record(&binding.id).await?.ok_or_else(|| {
            TalosError::new(
                talos_error::ErrorCode::SessionNotFound,
                "Session binding is unavailable.",
            )
        })?;
        if record.user_id != binding.user_id
            || record.workspace_id != binding.workspace_id
            || record.project_id != binding.project_id
            || record.tree_root_session_id != binding.tree_root_session_id
            || record.provider_kind != binding.provider_kind
            || record.bound_agent_id != binding.bound_agent_id
        {
            return Err(TalosError::authorization_denied());
        }
        Ok(record)
    }

    pub(crate) async fn resolve_read_only_settings(
        &self,
        mut hydrated: SessionRecord,
    ) -> TalosResult<SessionRecord> {
        if hydrated.title.is_empty() {
            hydrated.title = DEFAULT_SESSION_TITLE.to_string();
        }
        if hydrated.conf.model_selection.is_none() {
            hydrated.conf.model_selection =
                Some(self.read_only_fallback_model_selection(&hydrated).await);
        }
        Ok(hydrated)
    }

    async fn read_only_fallback_model_selection(
        &self,
        record: &SessionRecord,
    ) -> talos_types::ModelSelection {
        if let Ok(environment) = self
            .local_environment(talos_types::LOCAL_COMPUTER_ID, &record.user_id)
            .await
        {
            if let Ok(catalog) = environment
                .list_models(
                    Self::environment_context(&record.user_id, Some(record.workspace_id.clone())),
                    agent_protocol::ModelListParams {
                        provider_kind: Some(record.provider_kind),
                        agent_id: record.bound_agent_id.clone(),
                        refresh: false,
                        prewarm: None,
                    },
                )
                .await
            {
                return catalog.default_model_selection;
            }
        }
        talos_types::ModelSelection::without_reasoning(talos_types::ModelRef {
            provider: "legacy".to_string(),
            id: "read-only".to_string(),
        })
    }
}
