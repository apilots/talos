//! Transfer executable settings to the authorized Computer. The Server retains placement.
use super::*;
use agent_protocol::SessionSettings;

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
    pub(super) fn routing_record(binding: talos_store::session::SessionBinding) -> SessionRecord {
        SessionRecord {
            id: binding.id,
            session_kind: binding.session_kind,
            agent_id: binding.agent_id,
            execution_node_id: binding.execution_node_id,
            tree_root_session_id: binding.tree_root_session_id,
            workspace_id: binding.workspace_id,
            user_id: binding.user_id,
            source_type: binding.source_type,
            source_provider: binding.source_provider,
            created_at: binding.created_at,
            project_id: binding.project_id,
            title: String::new(),
            environment: None,
            last_activity: binding.created_at,
            message_count: 0,
            latest_turn_seq: 0,
            usage: Default::default(),
            conf: Default::default(),
            current_directory: None,
            pinned: false,
        }
    }

    pub(crate) async fn load_binding(&self, id: &str) -> TalosResult<Option<SessionRecord>> {
        self.session_store
            .get_session_record(id)
            .await
            .map(|row| row.map(Self::routing_record))
    }

    pub(crate) async fn save_initial_settings(
        &self,
        _record: &SessionRecord,
        _namespace: &str,
    ) -> TalosResult<()> {
        Ok(())
    }

    pub(crate) async fn resolve_settings(
        &self,
        record: SessionRecord,
    ) -> TalosResult<SessionRecord> {
        self.session_store
            .load_hydrated_session(&record.id)
            .await?
            .ok_or_else(|| {
                TalosError::new(
                    talos_error::ErrorCode::SessionNotFound,
                    "Session binding is unavailable.",
                )
            })
    }

    pub(crate) async fn resolve_read_only_settings(
        &self,
        record: SessionRecord,
    ) -> TalosResult<SessionRecord> {
        let mut hydrated = match self.session_store.load_hydrated_session(&record.id).await {
            Ok(Some(hydrated)) => hydrated,
            Ok(None) => record,
            Err(error)
                if matches!(
                    error.error_code(),
                    talos_error::ErrorCode::ServiceUnavailable
                        | talos_error::ErrorCode::SessionNotFound
                        | talos_error::ErrorCode::ResourceNotFound
                        | talos_error::ErrorCode::PermissionDenied
                ) =>
            {
                record
            }
            Err(error) => return Err(error),
        };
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
        if let Ok(worker) = self
            .worker_environment(&record.execution_node_id, &record.user_id)
            .await
        {
            if let Ok(catalog) = worker
                .list_models(
                    Self::environment_context(&record.user_id, Some(record.workspace_id.clone())),
                    agent_protocol::ModelListParams {
                        agent_id: Some(record.agent_id.clone()),
                        provider_kind: None,
                        refresh: false,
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
