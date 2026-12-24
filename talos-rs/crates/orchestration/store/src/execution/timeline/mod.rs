//! Public positions, cross-generation checks and durable notices share the journal transaction.
mod active;
mod delivery;
mod read;
use super::*;
use agent_protocol::{SessionTimeline, SessionTimelineRequest, TimelineEntry};
use talos_agent_api::TimelineSystemNotice;

fn expired() -> TalosError {
    TalosError::new(
        ErrorCode::EventCursorExpired,
        "The timeline position is unavailable.",
    )
}

impl SqliteExecutionStore {
    pub async fn session_timeline(
        &self,
        user: &str,
        mut request: SessionTimelineRequest,
    ) -> TalosResult<SessionTimeline> {
        let id = &request.session_id;
        let generation = i64::try_from(request.generation).map_err(|_| expired())?;
        if user.is_empty() || id.is_empty() {
            return Err(TalosError::authorization_denied());
        }
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        if request.notice_json.is_some()
            || request.acknowledge_offset.is_some()
            || request.settled_offset.is_some()
        {
            sqlx::query("UPDATE sessions SET generation=generation WHERE session_key=?")
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(database_error)?;
        }
        let (valid, retired): (bool, bool) = sqlx::query_as(
            "SELECT CASE WHEN binding_json IS NOT NULL THEN
                        generation=?5 AND json_extract(binding_json,'$.workspace.user_id')=?2
                        AND json_extract(binding_json,'$.provider_kind')=?3
                        AND COALESCE(json_extract(binding_json,'$.bound_agent_id'),'')=COALESCE(?4,'')
                    ELSE
                        (settings IS NOT NULL OR initial_statistics IS NOT NULL OR NULLIF(title,'') IS NOT NULL OR pinned<>0)
                        AND generation=?5 AND COALESCE(workspace_user_id,user_id)=?2 AND provider_kind=?3
                    END, retired
             FROM sessions WHERE session_key=?1",
        )
        .bind(id)
        .bind(user)
        .bind(request.provider_kind.as_str())
        .bind(request.bound_agent_id.as_deref())
        .bind(generation)
        .fetch_optional(&mut *tx)
        .await
        .map_err(database_error)?
        .unwrap_or_default();
        // A failed binding deletion can retry after retirement. The journal has
        // no remaining effects, but must reject all history reads and writes.
        if valid
            && retired
            && request.delivery
            && request.acknowledge_offset.is_none()
            && request.settled_offset.is_none()
            && request.notice_json.is_none()
        {
            return Ok(SessionTimeline {
                generation: request.generation,
                ..Default::default()
            });
        }
        if !valid || retired {
            return Err(expired());
        }
        let mut reply = SessionTimeline {
            generation: request.generation,

            ..Default::default()
        };
        if request.delivery {
            delivery::apply(self, &mut tx, &request, &mut reply).await?;
        } else if let Some(body) = &request.notice_json {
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
                SELECT ?1,?2,?3,?4,?5 WHERE ?6 OR EXISTS(SELECT 1 FROM execution_events WHERE session_id=?1 AND generation=?2 AND turn_id=?3)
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
            reply.positions.push(TimelineEntry {
                event_seq,
                persisted_at,
                turn_id: turn.clone(),
                notice_json: Some(body),
                ..Default::default()
            });
        } else if request.active {
            reply.active_json = active::active(&mut tx, id, generation).await?;
        } else {
            if request.latest {
                request.descending = true;
                request.limit = Some(1);
            }
            reply.positions = read::positions(&mut tx, &request).await?;
            // Exact cursor lookups distinguish another Session of this owner
            // from expired history without exposing another account's positions.
            let exact = request
                .after
                .and_then(|n| n.checked_add(1))
                .filter(|seq| Some(*seq) == request.through);
            if let Some(seq) =
                exact.filter(|_| reply.positions.is_empty() && request.limit == Some(1))
            {
                let foreign: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM timeline t JOIN sessions s ON s.session_key=t.session_id
                     WHERE t.event_seq=? AND t.session_id<>? AND t.generation=s.generation
                       AND s.binding_json IS NOT NULL AND s.retired=0
                       AND json_extract(s.binding_json,'$.workspace.user_id')=?)",
                )
                .bind(seq)
                .bind(id)
                .bind(user)
                .fetch_one(&mut *tx)
                .await
                .map_err(database_error)?;
                if foreign {
                    return Err(TalosError::new(
                        ErrorCode::InvalidCursor,
                        "timeline cursor belongs to another Session",
                    ));
                }
            }
            if let Some(offset) = reply
                .positions
                .iter()
                .find_map(|row| row.execution_event_offset)
            {
                reply.previous_offset=sqlx::query_scalar("SELECT MAX(event_offset) FROM execution_events WHERE session_id=? AND generation=? AND event_offset<?")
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

#[cfg(test)]
#[path = "delivery_tests.rs"]
mod delivery_tests;
