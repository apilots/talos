use super::*;
use agent_protocol::{SessionDisplay, SessionDisplayRequest};
use talos_types::DEFAULT_SESSION_TITLE;

impl WorkerExecutionStore {
    pub async fn session_display(
        &self,
        user: &str,
        request: SessionDisplayRequest,
    ) -> TalosResult<SessionDisplay> {
        let SessionDisplayRequest {
            session_id,
            agent_id,
            generation,
            legacy_title,
            legacy_pinned,
            pinned,
        } = request;
        let generation = i64::try_from(generation).map_err(|_| {
            TalosError::new(ErrorCode::InvalidRequest, "Invalid Session generation.")
        })?;
        if user.is_empty() || session_id.is_empty() || agent_id.is_empty() {
            return Err(TalosError::authorization_denied());
        }
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        if !legacy_title.is_empty() || legacy_pinned || pinned.is_some() {
            sqlx::query(
                "INSERT INTO session_display(session_id,user_id,agent_id,generation,title,pinned)
                VALUES(?1,?2,?3,?4,NULLIF(?5,''),COALESCE(?6,?7))
                ON CONFLICT(session_id) DO UPDATE SET pinned=COALESCE(?6,session_display.pinned)
                WHERE session_display.user_id=?2 AND session_display.agent_id=?3",
            )
            .bind(&session_id)
            .bind(user)
            .bind(&agent_id)
            .bind(generation)
            .bind(legacy_title)
            .bind(pinned)
            .bind(legacy_pinned)
            .execute(&mut *tx)
            .await
            .map_err(database_error)?;
        }
        let result:Option<(String,bool)>=sqlx::query_as("SELECT COALESCE(
            CASE WHEN d.generation=?4 THEN d.title END,
            (SELECT json_extract(t.result_json,'$.outcome.title') FROM session_title_results t
             WHERE t.session_id=s.session_id AND t.generation=s.generation
             AND json_extract(t.result_json,'$.outcome.type')='generated' ORDER BY t.rowid LIMIT 1),?5),
            COALESCE(d.pinned,0)
            FROM (SELECT ?1 AS session_id) b
            LEFT JOIN sessions s USING(session_id)
            LEFT JOIN session_display d USING(session_id)
            WHERE (s.session_id IS NULL OR (s.retired=0 AND s.generation=?4
              AND json_extract(s.binding_json,'$.workspace.user_id')=?2 AND json_extract(s.binding_json,'$.agent_id')=?3))
              AND (d.session_id IS NULL OR (d.user_id=?2 AND d.agent_id=?3 AND d.generation<=?4))")
            .bind(&session_id).bind(user).bind(&agent_id).bind(generation).bind(DEFAULT_SESSION_TITLE)
            .fetch_optional(&mut *tx).await.map_err(database_error)?;
        let (title, pinned) = result.ok_or_else(|| {
            TalosError::new(
                ErrorCode::SessionNotFound,
                "Session binding is unavailable.",
            )
        })?;
        tx.commit().await.map_err(database_error)?;
        Ok(SessionDisplay { title, pinned })
    }
}
#[cfg(test)]
#[path = "display_tests.rs"]
mod tests;
