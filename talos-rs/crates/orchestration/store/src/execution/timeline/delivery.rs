//! Advance delivery only over facts committed by this execution runtime.
use super::*;
use agent_protocol::PendingEffect;

pub(super) async fn apply(
    store: &SqliteExecutionStore,
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    request: &SessionTimelineRequest,
    reply: &mut SessionTimeline,
) -> TalosResult<()> {
    let id = &request.session_id;
    let generation = request.generation as i64;
    let current: i64 = sqlx::query_scalar(
        "SELECT delivered_offset FROM sessions WHERE session_key=? AND generation=? AND binding_json IS NOT NULL",
    )
    .bind(id)
    .bind(generation)
    .fetch_optional(&mut **tx)
    .await
    .map_err(database_error)?
    .unwrap_or_default();
    reply.previous_offset = Some(current);
    reply.delivered_offset = current;
    if let Some(end) = request.acknowledge_offset {
        if request.after_execution_event_offset.unwrap_or_default() > current {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Delivery page starts after the acknowledged cursor.",
            ));
        }
        if end > current {
            let changed=sqlx::query("UPDATE sessions SET delivered_offset=?1 WHERE session_key=?2 AND generation=?3 AND binding_json IS NOT NULL
                AND EXISTS(SELECT 1 FROM execution_events WHERE session_id=?2 AND generation=?3 AND event_offset=?1)")
                .bind(end).bind(id).bind(generation).execute(&mut **tx).await.map_err(database_error)?;
            if changed.rows_affected() != 1 {
                return Err(expired());
            }
            reply.delivered_offset = end;
        }
    }
    if let Some(offset) = request.settled_offset {
        if offset > current {
            return Err(expired());
        }
        store
            .retry_usage(tx, id, request.generation, offset)
            .await?;
        sqlx::query("UPDATE execution_events SET settled=1 WHERE session_id=? AND generation=? AND event_offset=? AND settlement_json IS NOT NULL")
            .bind(id).bind(generation).bind(offset).execute(&mut **tx).await.map_err(database_error)?;
    }
    if request.pending_effects {
        let rows: Vec<(String, i64, i64, bool, Option<String>)> = sqlx::query_as(
            "SELECT e.turn_id,e.event_offset,t.persisted_at,e.event_kind='turnCompleted',
             json_extract(e.settlement_json,'$.missing_registration')
             FROM execution_events e JOIN timeline t ON t.execution_event_offset=e.event_offset
             WHERE e.session_id=? AND e.generation=? AND e.event_offset<=?
             AND e.settlement_json IS NOT NULL AND e.settled=0 ORDER BY e.event_offset LIMIT 256",
        )
        .bind(id)
        .bind(generation)
        .bind(current)
        .fetch_all(&mut **tx)
        .await
        .map_err(database_error)?;
        reply.pending = rows
            .into_iter()
            .map(
                |(turn_id, offset, occurred_at, completed, missing_registration)| PendingEffect {
                    turn_id,
                    offset,
                    occurred_at,
                    completed,
                    missing_registration,
                },
            )
            .collect();
    }
    Ok(())
}
