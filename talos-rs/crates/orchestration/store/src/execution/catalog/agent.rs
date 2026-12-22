//! User-scoped presentation belongs to the same Computer as the Agent definition.
use super::*;
use agent_protocol::{AgentPresentation, AgentPresentationRequest, AgentPresentationResult};
use sqlx::Row;

impl WorkerExecutionStore {
    pub async fn list_agent_catalog(
        &self,
        user: &str,
        query: agent_protocol::CatalogQuery,
        definitions: Vec<agent_protocol::AgentDefinitionObservation>,
    ) -> TalosResult<agent_protocol::CatalogPage> {
        use agent_protocol::{CatalogEntry, CatalogPage};
        let mut bindings: std::collections::HashMap<_, _> = query
            .bindings
            .into_iter()
            .map(|b| (b.agent_id.clone(), b))
            .collect();
        let mut candidates = Vec::new();
        for definition in definitions {
            if definition.system || !definition.name.to_ascii_lowercase().contains(&query.search) {
                continue;
            }
            let Some(binding) = bindings.remove(&definition.agent_id) else {
                continue;
            };
            if definition.conversation_session_id != binding.conversation_session_id {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Agent binding changed during catalog read.",
                ));
            }
            candidates.push((definition, binding.created_at));
        }
        let ids: Vec<_> = candidates
            .iter()
            .filter_map(|(d, _)| {
                Some((
                    d.conversation_session_id.as_deref()?,
                    d.agent_id.as_str(),
                    None,
                ))
            })
            .collect();
        let mut activity = Self::binding_activity(&self.pool, user, &ids)
            .await?
            .into_iter();
        let mut page = Vec::new();
        for (definition, created_at) in candidates {
            let time = definition
                .conversation_session_id
                .as_ref()
                .and_then(|_| activity.next())
                .filter(|t| *t > 0);
            let order = time.unwrap_or(created_at);
            if query.after_activity.is_some_and(|after| {
                order > after
                    || (order == after
                        && (query.node_order < 0
                            || (query.node_order == 0 && definition.agent_id <= query.after_agent)))
            }) {
                continue;
            }
            page.push((order, definition, time));
        }
        page.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.agent_id.cmp(&b.1.agent_id)));
        let page: Vec<_> = page
            .into_iter()
            .take(query.limit.min(101) as usize)
            .collect();
        let mut presentations = if page.is_empty() || user.is_empty() {
            std::collections::HashMap::new()
        } else {
            let agent_ids: Vec<&str> = page.iter().map(|(_, d, _)| d.agent_id.as_str()).collect();
            let rows = sqlx::query(
                "SELECT agent_id,shape,color,file_id,model_selection,revision,created_at,updated_at
                 FROM agents
                 WHERE node_id='embedded' AND pending=0 AND retired=0
                   AND user_id IN ('', ?) AND revision>0
                   AND agent_id IN (SELECT value FROM json_each(?))",
            )
            .bind(user)
            .bind(encode(&agent_ids)?)
            .fetch_all(&self.pool)
            .await
            .map_err(database_error)?;
            let mut map = std::collections::HashMap::with_capacity(rows.len());
            for row in rows {
                let id: String = row.get("agent_id");
                map.insert(id, decode_presentation_row(&row)?);
            }
            map
        };
        let entries = page
            .into_iter()
            .map(|(_, definition, activity)| {
                let presentation = presentations.remove(&definition.agent_id);
                CatalogEntry {
                    definition: Some(definition),
                    presentation,
                    activity,
                }
            })
            .collect();
        Ok(CatalogPage { entries })
    }

    pub async fn agent_presentation(
        &self,
        user: &str,
        request: AgentPresentationRequest,
    ) -> TalosResult<AgentPresentationResult> {
        let AgentPresentationRequest { agent_id, change } = request;
        if user.is_empty() || agent_id.is_empty() {
            return Err(TalosError::authorization_denied());
        }
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        if let Some(value) = &change {
            let model = value
                .model_selection
                .as_ref()
                .map(encode)
                .transpose()?
                .unwrap_or_default();
            let revision = i64::try_from(value.revision).map_err(|_| {
                TalosError::new(ErrorCode::InvalidRequest, "Invalid Agent revision.")
            })?;
            let now = chrono::Utc::now().timestamp();
            let result = if revision == 0 {
                sqlx::query(
                    "INSERT INTO agents(node_id,agent_id,user_id,shape,color,file_id,model_selection,revision,created_at,updated_at)
                     VALUES('embedded',?,?,NULLIF(?,''),NULLIF(?,''),NULLIF(?,''),NULLIF(?,''),1,?,?)
                     ON CONFLICT(node_id,agent_id) WHERE pending=0 DO UPDATE SET
                       user_id=excluded.user_id,
                       retired=0,
                       shape=excluded.shape,
                       color=excluded.color,
                       file_id=excluded.file_id,
                       model_selection=excluded.model_selection,
                       revision=CASE WHEN agents.retired=1 THEN 1 ELSE agents.revision+1 END,
                       created_at=CASE WHEN agents.created_at=0 OR agents.retired=1 THEN excluded.created_at ELSE agents.created_at END,
                       updated_at=excluded.updated_at
                     WHERE (agents.retired=1 OR (agents.revision=0 AND agents.user_id IN ('', excluded.user_id)))",
                )
                .bind(&agent_id)
                .bind(user)
                .bind(&value.shape)
                .bind(&value.color)
                .bind(&value.file_id)
                .bind(&model)
                .bind(now)
                .bind(now)
                .execute(&mut *tx)
                .await
                .map_err(database_error)?
            } else {
                sqlx::query(
                    "UPDATE agents
                     SET user_id=?,shape=NULLIF(?,''),color=NULLIF(?,''),file_id=NULLIF(?,''),model_selection=NULLIF(?,''),
                         revision=revision+1,updated_at=?
                     WHERE node_id='embedded' AND agent_id=? AND pending=0 AND retired=0
                       AND user_id IN ('', ?) AND revision=?",
                )
                .bind(user)
                .bind(&value.shape)
                .bind(&value.color)
                .bind(&value.file_id)
                .bind(&model)
                .bind(now)
                .bind(&agent_id)
                .bind(user)
                .bind(revision)
                .execute(&mut *tx)
                .await
                .map_err(database_error)?
            };
            if result.rows_affected() != 1 {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Agent metadata changed; reload it before saving.",
                ));
            }
        }
        let row = sqlx::query(
            "SELECT shape,color,file_id,model_selection,revision,created_at,updated_at
             FROM agents
             WHERE node_id='embedded' AND agent_id=? AND pending=0 AND retired=0
               AND user_id IN ('', ?) AND revision>0",
        )
        .bind(&agent_id)
        .bind(user)
        .fetch_optional(&mut *tx)
        .await
        .map_err(database_error)?;
        let value = row.as_ref().map(decode_presentation_row).transpose()?;
        if let Some(change) = change {
            if !value.as_ref().is_some_and(|v| {
                v.revision > change.revision
                    && v.shape == change.shape
                    && v.color == change.color
                    && v.file_id == change.file_id
                    && v.model_selection == change.model_selection
            }) {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Agent metadata changed; reload it before saving.",
                ));
            }
        }
        tx.commit().await.map_err(database_error)?;
        Ok(AgentPresentationResult { value })
    }
}

fn decode_presentation_row(row: &sqlx::sqlite::SqliteRow) -> TalosResult<AgentPresentation> {
    let model_raw: Option<String> = row.get("model_selection");
    Ok(AgentPresentation {
        shape: row.get::<Option<String>, _>("shape").unwrap_or_default(),
        color: row.get::<Option<String>, _>("color").unwrap_or_default(),
        file_id: row.get::<Option<String>, _>("file_id").unwrap_or_default(),
        model_selection: model_raw
            .as_deref()
            .filter(|raw| !raw.trim().is_empty())
            .map(decode::<Option<talos_types::ModelSelection>>)
            .transpose()?
            .flatten(),
        revision: row.get::<i64, _>("revision") as u64,
        created_at: row.get("created_at"),
        updated_at: row.get("updated_at"),
    })
}

#[cfg(test)]
#[path = "agent_tests.rs"]
mod tests;
