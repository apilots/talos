//! Public positions, cross-generation checks and durable notices share the journal transaction.
use super::*;
use agent_protocol::{SessionTimeline, SessionTimelineRequest, TimelineImport};
use talos_agent_api::TimelineSystemNotice;

fn expired() -> TalosError {
    TalosError::new(
        ErrorCode::EventCursorExpired,
        "The timeline position is unavailable.",
    )
}

impl WorkerExecutionStore {
    pub async fn session_timeline(
        &self,
        user: &str,
        mut request: SessionTimelineRequest,
    ) -> TalosResult<SessionTimeline> {
        let id = &request.session_id;
        let generation = i64::try_from(request.generation).map_err(|_| expired())?;
        if user.is_empty() || id.is_empty() || request.agent_id.is_empty() {
            return Err(TalosError::authorization_denied());
        }
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        if request.notice_json.is_some() || !request.imports.is_empty() {
            sqlx::query("UPDATE session_display SET generation=generation WHERE session_id=?")
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(database_error)?;
        }
        let valid:bool=sqlx::query_scalar("SELECT CASE WHEN s.session_id IS NOT NULL THEN
            s.retired=0 AND s.generation=?4 AND json_extract(s.binding_json,'$.workspace.user_id')=?2
            AND json_extract(s.binding_json,'$.agent_id')=?3
            ELSE d.session_id IS NOT NULL AND d.user_id=?2 AND d.agent_id=?3 AND d.generation=?4 END
            FROM (SELECT ?1 AS session_id) b LEFT JOIN sessions s USING(session_id)
            LEFT JOIN session_display d USING(session_id)")
            .bind(id).bind(user).bind(&request.agent_id).bind(generation)
            .fetch_one(&mut *tx).await.map_err(database_error)?;
        if !valid {
            return Err(expired());
        }
        let mut reply = SessionTimeline {
            generation: request.generation,
            inserted: !request.imports.is_empty(),
            ..Default::default()
        };
        for row in &request.imports {
            if row.event_seq <= 0 || row.event_seq >= 1 << 50 {
                return Err(expired());
            }
            if let (Some(offset), Some(sequence)) = (row.worker_offset, row.sequence) {
                let changed=sqlx::query("UPDATE timeline SET event_seq=?1,persisted_at=?2 WHERE session_id=?3 AND generation=?4 AND turn_id=?5 AND worker_offset=?6
                 AND (event_seq >= 1125899906842624 OR event_seq=?1) AND EXISTS(SELECT 1 FROM agent_events WHERE event_offset=?6 AND sequence=?7)")
                    .bind(row.event_seq).bind(row.persisted_at).bind(id).bind(generation).bind(&row.turn_id).bind(offset).bind(sequence as i64)
                    .execute(&mut *tx).await.map_err(database_error)?;
                if changed.rows_affected() != 1 {
                    return Err(expired());
                }
            } else if let Some(body) = &row.notice_json {
                let notice: TimelineSystemNotice = decode(body)?;
                if notice.identity.session_id != *id || notice.identity.turn_id != row.turn_id {
                    return Err(expired());
                }
                let change=sqlx::query("INSERT INTO timeline(session_id,generation,turn_id,event_seq,notice_json,persisted_at)
                    VALUES(?,?,?,?,?,?) ON CONFLICT(event_seq) DO UPDATE SET event_seq=excluded.event_seq
                    WHERE timeline.session_id=excluded.session_id AND timeline.generation=excluded.generation AND timeline.notice_json=excluded.notice_json AND timeline.turn_id=excluded.turn_id")
                    .bind(id).bind(generation).bind(&row.turn_id).bind(row.event_seq).bind(body).bind(row.persisted_at)
                    .execute(&mut *tx).await.map_err(database_error)?;
                if change.rows_affected() != 1 {
                    return Err(expired());
                }
            } else {
                return Err(expired());
            }
        }
        if let Some(body) = &request.notice_json {
            let notice: TimelineSystemNotice = decode(body)?;
            let turn = &notice.identity.turn_id;
            if notice.identity.session_id != *id || turn.is_empty() {
                return Err(expired());
            }
            let placement = matches!(
                notice.notice.content,
                talos_agent_api::SystemNoticeContent::GitPlacement(_)
            );
            let seq:Option<(i64,i64)>=sqlx::query_as("INSERT INTO timeline(session_id,generation,turn_id,notice_json,notice_key)
                SELECT ?1,?2,?3,?4,?5 WHERE ?6 OR EXISTS(SELECT 1 FROM agent_events WHERE session_id=?1 AND generation=?2 AND turn_id=?3)
                ON CONFLICT(session_id,generation,turn_id,notice_key) DO NOTHING RETURNING event_seq,persisted_at")
                .bind(id).bind(generation).bind(turn).bind(body).bind(&request.notice_key).bind(placement)
                .fetch_optional(&mut *tx).await.map_err(database_error)?;
            reply.inserted = seq.is_some();
            let (event_seq,persisted_at,body)=match seq{
              Some((seq,at))=>(seq,at,body.clone()),
              None=>sqlx::query_as("SELECT event_seq,persisted_at,notice_json FROM timeline WHERE session_id=? AND generation=? AND turn_id=? AND notice_key=?")
                .bind(id).bind(generation).bind(turn).bind(&request.notice_key)
                .fetch_optional(&mut *tx).await.map_err(database_error)?.ok_or_else(expired)?
            };
            reply.positions.push(TimelineImport {
                event_seq,
                persisted_at,
                turn_id: turn.clone(),
                notice_json: Some(body),
                ..Default::default()
            });
        } else if request.active {
            reply.active_json = super::timeline_active::active(&mut tx, id, generation).await?;
        } else if request.imports.is_empty() {
            if request.latest {
                request.descending = true;
                request.limit = Some(1);
            }
            reply.positions = super::timeline_read::positions(&mut tx, &request).await?;
            if let Some(offset) = reply.positions.iter().find_map(|row| row.worker_offset) {
                reply.previous_offset=sqlx::query_scalar("SELECT MAX(event_offset) FROM agent_events WHERE session_id=? AND generation=? AND event_offset<?")
                  .bind(id).bind(generation).bind(offset).fetch_one(&mut *tx).await.map_err(database_error)?;
            }
        }
        tx.commit().await.map_err(database_error)?;
        Ok(reply)
    }
}

#[cfg(test)]
#[path = "timeline_tests.rs"]
mod tests;
