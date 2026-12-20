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
    pub(crate) async fn load_binding(&self, id: &str) -> TalosResult<Option<SessionRecord>> {
        self.session_store.get_session_record(id).await
    }

    pub(super) async fn save_initial_settings(
        &self,
        record: &SessionRecord,
        namespace: &str,
    ) -> TalosResult<SessionRecord> {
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
        let mut binding = record.clone();
        binding.conf = Default::default();
        binding.current_directory = None;
        binding.environment = None;
        binding.message_count = 0;
        binding.latest_turn_seq = 0;
        binding.usage = Default::default();
        Ok(binding)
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
        let generation = self.product_history_generation(&record.id).await?;
        let importing = expected.is_none() && pinned.is_none();
        let display = worker
            .session_display(
                Self::environment_context(&namespace, Some(record.workspace_id.clone())),
                SessionDisplayRequest {
                    session_id: record.id.clone(),
                    agent_id: record.agent_id.clone(),
                    generation,
                    legacy_title: if importing && record.has_real_title() {
                        record.title.clone()
                    } else {
                        String::new()
                    },
                    legacy_pinned: importing && record.pinned,
                    pinned,
                    settings: ((importing && record.conf.model_selection.is_some())
                        || expected.is_some())
                    .then(|| settings(record))
                    .transpose()?,
                    expected_settings: expected,
                    initial_statistics: (importing && record.conf.model_selection.is_some())
                        .then(|| statistics(record)),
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
        if importing
            && (record.conf.model_selection.is_some() || record.has_real_title() || record.pinned)
        {
            self.session_store
                .confirm_display_import(record, generation)
                .await?;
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
            record.last_activity = record.last_activity.max(stats.last_activity);
        }
        record.title = display.title;
        record.pinned = display.pinned;
        Ok(record)
    }
}
