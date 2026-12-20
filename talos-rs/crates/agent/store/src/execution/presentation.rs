//! User-scoped presentation belongs to the same Computer as the Agent definition.
use super::*;
use agent_protocol::{
    harness_pb::{decode_model_selection, encode_model_selection},
    AgentPresentation, AgentPresentationRequest, AgentPresentationResult,
};
use sqlx::Row;

impl WorkerExecutionStore {
    pub async fn agent_presentation(
        &self,
        user: &str,
        request: AgentPresentationRequest,
    ) -> TalosResult<AgentPresentationResult> {
        let AgentPresentationRequest {
            agent_id,
            legacy,
            change,
        } = request;
        if user.is_empty() || agent_id.is_empty() {
            return Err(TalosError::authorization_denied());
        }
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        for (import, value) in [(true, legacy.as_ref()), (false, change.as_ref())] {
            let Some(value) = value else { continue };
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
            if import || revision == 0 {
                sqlx::query("INSERT INTO agent_presentation(user_id,agent_id,shape,color,file_id,model_selection,revision,created_at,updated_at)
                    VALUES(?,?,?,?,?,?,?,?,?) ON CONFLICT(user_id,agent_id) DO NOTHING")
                    .bind(user).bind(&agent_id).bind(&value.shape).bind(&value.color).bind(&value.file_id).bind(model)
                    .bind(if import {revision}else{1}).bind(if import {value.created_at}else{now}).bind(if import {value.updated_at}else{now})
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
