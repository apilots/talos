//! Transfer executable settings to the authorized Computer. The Server retains placement.
use super::*;
use agent_protocol::{
    generated_pb_codecs as pb, harness_pb, SessionDisplay, SessionDisplayRequest, SessionSettings,
};

pub(super) fn settings(record: &SessionRecord) -> TalosResult<SessionSettings> {
    Ok(SessionSettings {
        model_selection: record
            .conf
            .model_selection
            .clone()
            .map(harness_pb::encode_model_selection),
        permission_mode: record
            .conf
            .user_permission_mode
            .map(pb::encode_permission_mode),
        current_directory: record
            .current_directory
            .as_deref()
            .map(|p| {
                p.to_str()
                    .map(str::to_owned)
                    .ok_or_else(|| TalosError::internal("Invalid Session directory."))
            })
            .transpose()?,
        environment: record
            .environment
            .clone()
            .map(pb::encode_session_environment)
            .transpose()?,
    })
}

fn statistics(record: &SessionRecord) -> agent_protocol::SessionStatistics {
    agent_protocol::SessionStatistics {
        tokens: Some(pb::encode_token_usage_infallible(
            record.usage.tokens.clone(),
        )),
        context: record
            .usage
            .context
            .clone()
            .map(pb::encode_context_usage_infallible),
        message_count: record.message_count,
        created_at: record.created_at,
        last_activity: record.last_activity,
    }
}
impl SessionService {
    // Only the Worker can fill display fields. An unresolved route has no model
    // selection and cannot be returned as SessionInfo.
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
        record: &SessionRecord,
        namespace: &str,
    ) -> TalosResult<()> {
        let worker = self
            .worker_environment(&record.execution_node_id, &record.user_id)
            .await?;
        let request = SessionDisplayRequest {
            session_id: record.id.clone(),
            agent_id: record.agent_id.clone(),
            settings: Some(settings(record)?),
            initial_statistics: Some(statistics(record)),
            ..Default::default()
        };
        let saved = worker
            .session_display(
                Self::environment_context(namespace, Some(record.workspace_id.clone())),
                request.clone(),
            )
            .await?;
        if saved.statistics.is_none() || saved.settings != request.settings {
            return Err(TalosError::new(
                talos_error::ErrorCode::Conflict,
                "Session settings already exist on this Computer.",
            ));
        }
        Ok(())
    }

    pub(super) async fn read_or_change_settings(
        &self,
        record: &SessionRecord,
        pinned: Option<bool>,
        expected: Option<SessionSettings>,
    ) -> TalosResult<SessionDisplay> {
        let worker = self
            .worker_environment(&record.execution_node_id, &record.user_id)
            .await?;
        let namespace = self.workspace_user_id(record).await?;

        let display = worker
            .session_display(
                Self::environment_context(&namespace, Some(record.workspace_id.clone())),
                SessionDisplayRequest {
                    session_id: record.id.clone(),
                    agent_id: record.agent_id.clone(),
                    pinned,
                    settings: expected.as_ref().map(|_| settings(record)).transpose()?,
                    expected_settings: expected,
                    ..Default::default()
                },
            )
            .await?;
        if display.statistics.is_none()
            || (record.conf.model_selection.is_some() && display.settings.is_none())
        {
            return Err(TalosError::new(
                talos_error::ErrorCode::ServiceUnavailable,
                "Computer does not support Session settings.",
            ));
        }
        Ok(display)
    }

    pub(crate) async fn resolve_settings(
        &self,
        record: SessionRecord,
    ) -> TalosResult<SessionRecord> {
        let display = self.read_or_change_settings(&record, None, None).await?;
        Self::apply_display(record, display)
    }

    pub(crate) async fn resolve_read_only_settings(
        &self,
        record: SessionRecord,
    ) -> TalosResult<SessionRecord> {
        let mut hydrated = match self.read_or_change_settings(&record, None, None).await {
            Ok(display) => Self::apply_display(record, display)?,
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

    pub(super) fn apply_display(
        mut record: SessionRecord,
        display: SessionDisplay,
    ) -> TalosResult<SessionRecord> {
        if let Some(saved) = display.settings {
            record.conf.model_selection = saved
                .model_selection
                .map(|v| harness_pb::decode_model_selection(Some(v)))
                .transpose()?;
            record.conf.user_permission_mode = saved
                .permission_mode
                .map(|v| {
                    pb::decode_permission_mode(v, || {
                        TalosError::internal("Invalid Session permission mode.")
                    })
                })
                .transpose()?;
            record.environment = saved
                .environment
                .map(pb::decode_session_environment)
                .transpose()?;
            record.current_directory = saved.current_directory.map(PathBuf::from);
        }
        if let Some(stats) = display.statistics {
            record.message_count = stats.message_count;
            record.latest_turn_seq = stats.message_count / 2;
            record.usage.tokens = stats
                .tokens
                .map(pb::decode_token_usage_infallible)
                .unwrap_or_default();
            record.usage.context = stats.context.map(pb::decode_context_usage_infallible);
            if stats.created_at != 0 {
                record.created_at = stats.created_at;
            }
            record.last_activity = if stats.last_activity == 0 {
                record.created_at
            } else {
                stats.last_activity
            };
        }
        record.title = display.title;
        record.pinned = display.pinned;
        Ok(record)
    }
}
