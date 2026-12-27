//! Advance delivery only over facts committed by this execution runtime.
use super::*;
async fn current(tx: &mut Transaction<'_, Sqlite>, id: &str, generation: i64) -> TalosResult<i64> {
    let current: i64 = sqlx::query_scalar(
        "SELECT delivered_offset FROM sessions WHERE session_key=? AND generation=? AND binding_json IS NOT NULL",
    )
    .bind(id)
    .bind(generation)
    .fetch_optional(&mut **tx)
    .await
    .map_err(database_error)?
    .unwrap_or_default();
    Ok(current)
}
pub(super) async fn update(
    store: &SqliteExecutionStore,
    tx: &mut Transaction<'_, Sqlite>,
    id: &str,
    epoch: u64,
    change: DeliveryWrite,
) -> TalosResult<i64> {
    let generation = epoch as i64;
    let current = current(tx, id, generation).await?;
    match change {
        DeliveryWrite::Acknowledge {
            after,
            through: end,
        } => {
            if after > current {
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
            }
        }
        DeliveryWrite::Settle { offset } => {
            if offset > current {
                return Err(expired());
            }
            store.retry_usage(tx, id, epoch, offset).await?;
            sqlx::query("UPDATE execution_events SET settled=1 WHERE session_id=? AND generation=? AND event_offset=? AND settlement_json IS NOT NULL")
            .bind(id).bind(generation).bind(offset).execute(&mut **tx).await.map_err(database_error)?;
        }
    }
    Ok(current)
}
pub(super) async fn read(
    tx: &mut Transaction<'_, Sqlite>,
    id: &str,
    epoch: u64,
    query: DeliveryRead,
) -> TalosResult<DeliveryState> {
    let generation = epoch as i64;
    let current = current(tx, id, generation).await?;
    let mut reply = DeliveryState {
        delivered_offset: current,
        ..Default::default()
    };
    if matches!(query, DeliveryRead::Pending) {
        type PendingSettlementRow = (String, i64, i64, i64, bool, Option<String>, Option<String>);
        let rows: Vec<PendingSettlementRow> = sqlx::query_as(
            "SELECT e.turn_id,e.sequence,e.event_offset,t.persisted_at,e.event_kind='turnCompleted',
             json_extract(e.settlement_json,'$.type'),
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
                |(
                    turn_id,
                    sequence,
                    offset,
                    occurred_at,
                    completed,
                    settlement_type,
                    missing_registration,
                )| {
                    let sequence = u64::try_from(sequence).map_err(|_| {
                        TalosError::internal(
                            "Execution store returned an invalid settlement sequence.",
                        )
                    })?;
                    let kind = match settlement_type.as_deref() {
                        Some("waitingForInput") => PendingEffectKind::WaitingForInput,
                        Some("finished") => PendingEffectKind::Terminal,
                        _ => {
                            return Err(TalosError::internal(
                                "Execution store returned an invalid settlement type.",
                            ))
                        }
                    };
                    let registration_warning = match missing_registration.as_deref() {
                        None => None,
                        Some("goal") => Some(talos_types::AutomationMode::Goal),
                        Some("loop") => Some(talos_types::AutomationMode::Loop),
                        _ => {
                            return Err(TalosError::internal(
                                "Execution store returned an invalid automation mode.",
                            ))
                        }
                    };
                    Ok(PendingEffect {
                        cursor: AgentSessionEventCursor {
                            session_id: id.into(),
                            generation: epoch,
                            offset,
                        },
                        identity: talos_agent_api::AgentTurnRef::new(id, turn_id),
                        sequence,
                        occurred_at,
                        kind,
                        completed,
                        registration_warning,
                    })
                },
            )
            .collect::<TalosResult<_>>()?;
    }
    Ok(reply)
}
