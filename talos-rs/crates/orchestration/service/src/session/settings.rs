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
    pub(crate) async fn list_sessions(
        &self,
        query: SessionQuery,
        include_agent_identity: bool,
    ) -> TalosResult<Vec<talos_types::SessionListEntry>> {
        let mut query = query;
        let limit = query.limit.take().unwrap_or(usize::MAX);
        let offset = query.offset.take().unwrap_or_default();
        let after = query.after.take();
        let mut groups = std::collections::BTreeMap::new();
        for (record, namespace, generation) in
            self.session_store.list_session_bindings(&query).await?
        {
            groups
                .entry((
                    record.execution_node_id.clone(),
                    record.user_id.clone(),
                    namespace,
                ))
                .or_insert_with(std::collections::HashMap::new)
                .insert(record.id.clone(), (record, generation));
        }
        let mut sessions = Vec::new();
        for ((node, owner, namespace), mut records) in groups {
            let worker = self.worker_environment(&node, &owner).await?;
            let page = worker
                .list_session_displays(
                    Self::environment_context(&namespace, None),
                    agent_protocol::SessionDisplayQuery {
                        bindings: records
                            .values()
                            .map(|(record, generation)| agent_protocol::SessionListKey {
                                session_id: record.id.clone(),
                                agent_id: record.agent_id.clone(),
                                generation: *generation,
                                baseline: record.last_activity,
                            })
                            .collect(),
                        after_activity: after.as_ref().map_or(0, |c| c.last_activity),
                        after_id: after
                            .as_ref()
                            .map(|c| c.session_id.clone())
                            .unwrap_or_default(),
                        limit: limit.saturating_add(offset) as u64,
                    },
                )
                .await?;
            for row in page.rows {
                let (record, _) = records
                    .remove(&row.session_id)
                    .ok_or_else(TalosError::authorization_denied)?;
                let display = row
                    .display
                    .filter(|v| v.statistics.is_some())
                    .ok_or_else(|| TalosError::internal("Missing Session display."))?;
                let has_active_turn = display.has_active_turn;
                let record = Self::apply_display(record, display)?;
                SessionConfigOverridePolicy::validate_conf(&record.conf)?;
                let mut info = self.session_info(&record).await?;
                if include_agent_identity {
                    info.agent_id = Some(record.agent_id.clone());
                }
                sessions.push(talos_types::SessionListEntry {
                    session: info,
                    has_active_turn,
                });
            }
        }
        sessions.sort_unstable_by(|a, b| {
            b.session
                .last_activity
                .cmp(&a.session.last_activity)
                .then_with(|| a.session.id.cmp(&b.session.id))
        });
        Ok(sessions.into_iter().skip(offset).take(limit).collect())
    }

    pub(crate) async fn load_binding(&self, id: &str) -> TalosResult<Option<SessionRecord>> {
        self.session_store.get_session_record(id).await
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
        let generation = self.product_history_generation(&record.id).await?;

        let display = worker
            .session_display(
                Self::environment_context(&namespace, Some(record.workspace_id.clone())),
                SessionDisplayRequest {
                    session_id: record.id.clone(),
                    agent_id: record.agent_id.clone(),
                    generation,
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
