use super::*;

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
            // Activity lives on Worker. Each batch contributes its top offset + limit
            // candidates to the global ordering, regardless of binding creation order.
            let mut bindings = records
                .values()
                .map(|(record, generation)| agent_protocol::SessionListKey {
                    session_id: record.id.clone(),
                    agent_id: record.agent_id.clone(),
                    generation: *generation,
                    baseline: record.created_at,
                })
                .collect::<Vec<_>>()
                .into_iter();
            while bindings.len() > 0 {
                let page = worker
                    .list_session_displays(
                        Self::environment_context(&namespace, None),
                        agent_protocol::SessionDisplayQuery {
                            bindings: bindings.by_ref().take(256).collect(),
                            after_activity: after.as_ref().map_or(0, |c| c.timestamp),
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
                    let record = Self::apply_display(Self::routing_record(record), display)?;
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
        }
        sessions.sort_unstable_by(|a, b| {
            b.session
                .last_activity
                .cmp(&a.session.last_activity)
                .then_with(|| a.session.id.cmp(&b.session.id))
        });
        Ok(sessions.into_iter().skip(offset).take(limit).collect())
    }
}
