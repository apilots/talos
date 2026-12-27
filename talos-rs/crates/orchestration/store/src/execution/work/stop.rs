//! Stop only descendants of an authenticated request. The write also fences
//! concurrent admissions, so a later interrupt never targets a different Turn.
use super::*;
use talos_agent_api::AgentTurnRef;

impl SqliteExecutionStore {
    pub async fn stop_agent_request(
        &self,
        primary: &str,
        request: &str,
    ) -> TalosResult<Option<Vec<AgentTurnRef>>> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let stopped:Vec<(String,Option<String>)>=sqlx::query_as(
            "WITH RECURSIVE scope(id) AS (
                SELECT d.request_id FROM agent_decisions d
                JOIN execution_events e ON e.event_offset=d.source_offset
                JOIN sessions s ON s.session_key=e.session_id AND s.generation=e.generation
                WHERE s.session_key=? AND s.kind='primary' AND e.turn_id=? AND d.request_id=e.turn_id
                UNION
                SELECT o.operation_id FROM scope q
                JOIN agent_decisions d ON d.request_id=q.id
                JOIN agent_operations o USING(source_offset)
                WHERE o.purpose='request'
            )
            UPDATE agent_operations SET state='stopped'
             WHERE state IN ('pending','admitted','stopped')
               AND (request_id IN (SELECT id FROM scope) OR source_offset IN
                 (SELECT source_offset FROM agent_decisions WHERE request_id IN (SELECT id FROM scope)))
            RETURNING target_session, admitted_turn"
        ).bind(primary).bind(request).fetch_all(&mut *tx).await.map_err(database_error)?;
        if stopped.is_empty() {
            return Ok(None);
        }
        super::super::automation::stop_request(&mut tx, primary, request).await?;
        let mut live = vec![];
        for (session, turn) in stopped {
            let Some(turn) = turn else { continue };
            let active:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM sessions s
                WHERE s.session_key=? AND s.active_turn_id=?
                  AND NOT EXISTS(SELECT 1 FROM agent_operations o WHERE o.target_session=s.session_key
                    AND o.target_generation=s.generation AND o.admitted_turn=s.active_turn_id AND o.state='admitted'))")
                .bind(&session).bind(&turn).fetch_one(&mut *tx).await.map_err(database_error)?;
            let identity = AgentTurnRef::new(session, turn);
            if active && !live.contains(&identity) {
                live.push(identity);
            }
        }
        tx.commit().await.map_err(database_error)?;
        Ok(Some(live))
    }
}
