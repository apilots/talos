//! User-scoped presentation belongs to the same Computer as the Agent definition.
use super::*;
use agent_protocol::{
    harness_pb::{decode_model_selection, encode_model_selection},
    AgentPresentation, AgentPresentationRequest, AgentPresentationResult,
};
use sqlx::Row;

impl WorkerExecutionStore {
    pub async fn list_agent_catalog(
        &self,
        user: &str,
        query: agent_protocol::CatalogQuery,
        definitions: Vec<agent_protocol::AgentDefinitionObservation>,
    ) -> TalosResult<agent_protocol::CatalogPage> {
        use agent_protocol::{
            generated_pb_codecs as pb, CatalogEntry, CatalogPage, SessionListKey,
        };
        let mut bindings: std::collections::HashMap<_, _> = query
            .bindings
            .into_iter()
            .map(|b| (b.agent_id.clone(), b))
            .collect();
        let mut candidates = Vec::new();
        let mut keys = Vec::new();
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
            if let (Some(id), Some(generation)) =
                (&binding.conversation_session_id, binding.generation)
            {
                keys.push(SessionListKey {
                    session_id: id.clone(),
                    agent_id: definition.agent_id.clone(),
                    generation,
                    baseline: 0,
                });
            }
            candidates.push((definition, binding.created_at));
        }
        let mut activity: std::collections::HashMap<_, _> = keys
            .iter()
            .zip(self.binding_activity(user, &keys).await?)
            .map(|(k, t)| (k.agent_id.as_str(), t))
            .collect();
        let mut page = Vec::new();
        for (definition, created_at) in candidates {
            let time = activity
                .remove(definition.agent_id.as_str())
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
        let mut entries = Vec::new();
        for (_, definition, activity) in page.into_iter().take(query.limit.min(101) as usize) {
            let presentation = self
                .agent_presentation(
                    user,
                    AgentPresentationRequest {
                        agent_id: definition.agent_id.clone(),
                        change: None,
                    },
                )
                .await?
                .value;
            entries.push(CatalogEntry {
                definition: Some(pb::encode_agent_definition_observation_infallible(
                    definition,
                )),
                presentation,
                activity,
            });
        }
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
            let model = encode(
                &value
                    .model_selection
                    .clone()
                    .map(|m| decode_model_selection(Some(m)))
                    .transpose()?,
            )?;
            let revision = i64::try_from(value.revision).map_err(|_| {
                TalosError::new(ErrorCode::InvalidRequest, "Invalid Agent revision.")
            })?;
            let now = chrono::Utc::now().timestamp();
            if revision == 0 {
                sqlx::query("INSERT INTO agent_presentation(user_id,agent_id,shape,color,file_id,model_selection,revision,created_at,updated_at)
                    VALUES(?,?,?,?,?,?,?,?,?) ON CONFLICT(user_id,agent_id) DO NOTHING")
                    .bind(user).bind(&agent_id).bind(&value.shape).bind(&value.color).bind(&value.file_id).bind(model)
                    .bind(1).bind(now).bind(now)
                    .execute(&mut *tx).await.map_err(database_error)?;
            } else {
                sqlx::query("UPDATE agent_presentation SET shape=?,color=?,file_id=?,model_selection=?,revision=revision+1,updated_at=?
                    WHERE user_id=? AND agent_id=? AND revision=?")
                    .bind(&value.shape).bind(&value.color).bind(&value.file_id).bind(model).bind(now)
                    .bind(user).bind(&agent_id).bind(revision).execute(&mut *tx).await.map_err(database_error)?;
            }
        }
        let row = sqlx::query("SELECT * FROM agent_presentation WHERE user_id=? AND agent_id=?")
            .bind(user)
            .bind(&agent_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(database_error)?;
        let value = row
            .map(|row| -> TalosResult<_> {
                Ok(AgentPresentation {
                    shape: row.get("shape"),
                    color: row.get("color"),
                    file_id: row.get("file_id"),
                    model_selection: decode::<Option<talos_types::ModelSelection>>(
                        row.get("model_selection"),
                    )?
                    .map(encode_model_selection),
                    revision: row.get::<i64, _>("revision") as u64,
                    created_at: row.get("created_at"),
                    updated_at: row.get("updated_at"),
                })
            })
            .transpose()?;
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
#[cfg(test)]
#[path = "presentation_tests.rs"]
mod tests;
