use super::*;

impl SessionService {
    pub(crate) async fn list_sessions(
        &self,
        mut query: SessionQuery,
        include_agent_identity: bool,
    ) -> TalosResult<Vec<talos_types::SessionListEntry>> {
        let limit = query.limit.take().unwrap_or(usize::MAX);
        let offset = query.offset.take().unwrap_or_default();
        let after = query.after.take();
        let mut rows = self.session_store.list_hydrated_sessions(&query).await?;
        if let Some(after) = &after {
            rows.retain(|(record, _)| {
                record.last_activity < after.timestamp
                    || (record.last_activity == after.timestamp && record.id > after.session_id)
            });
        }
        rows.sort_unstable_by(|(a, _), (b, _)| {
            b.last_activity
                .cmp(&a.last_activity)
                .then_with(|| a.id.cmp(&b.id))
        });
        let mut sessions = Vec::new();
        for (record, has_active_turn) in rows.into_iter().take(limit.saturating_add(offset)) {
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
        Ok(sessions.into_iter().skip(offset).take(limit).collect())
    }
}
