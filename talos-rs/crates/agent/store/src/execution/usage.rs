//! Commit usage with execution when possible. Reuse the journal on accounting failure.
use agent_protocol::{AgentExecutionCommand, AgentExecutionSettlement, AgentSessionContext};
use sqlx::{Sqlite, Transaction};
use talos_agent_api::{AgentEvent, AgentEventPayload, AgentStopReason};
use talos_error::{TalosError, TalosResult};
use talos_types::{ModelUsageKind, StopReason};

use super::{conflict, database_error, decode, WorkerExecutionStore};
use crate::profile::{write, ModelCallUsageUpdate, TurnUsageUpdate};

pub(super) async fn ensure_settled(
    tx: &mut Transaction<'_, Sqlite>,
    id: &str,
    generation: u64,
) -> TalosResult<()> {
    let pending: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM execution_events e JOIN execution_sessions s USING(session_id,generation)
        WHERE e.session_id=? AND e.generation=? AND e.settlement_json IS NOT NULL AND
        (e.usage_pending=1 OR (e.settled=0 AND e.event_offset<=s.delivered_offset)))",
    )
    .bind(id)
    .bind(generation as i64)
    .fetch_one(&mut **tx)
    .await
    .map_err(database_error)?;
    if pending {
        return Err(TalosError::new(
            talos_error::ErrorCode::Conflict,
            "Session settlement is still pending.",
        ));
    }
    Ok(())
}

impl WorkerExecutionStore {
    pub async fn advance_memory_progress(
        &self,
        session_id: &str,
        expected: u64,
        next: u64,
    ) -> TalosResult<()> {
        if next < expected {
            return Err(conflict());
        }
        let expected = i64::try_from(expected).map_err(|_| conflict())?;
        let next = i64::try_from(next).map_err(|_| conflict())?;
        let changed = sqlx::query("UPDATE execution_sessions SET memory_processed_until = ? WHERE session_id = ? AND memory_processed_until = ? AND ? <= COALESCE((SELECT MAX(event_offset) FROM execution_events WHERE session_id = ? AND generation = execution_sessions.generation),0)")
            .bind(next).bind(session_id).bind(expected).bind(next).bind(session_id).execute(&self.pool).await.map_err(database_error)?.rows_affected();
        if changed != 1 {
            return Err(conflict());
        }
        Ok(())
    }

    pub(super) async fn try_usage(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
        session: &AgentSessionContext,
        position: (u64, i64),
        event: &AgentEvent,
        settlement: &AgentExecutionSettlement,
    ) -> TalosResult<()> {
        use sqlx::Acquire;
        let mut attempt = tx.begin().await.map_err(database_error)?;
        if self
            .settle_usage(&mut attempt, session, position, event, settlement)
            .await
            .is_ok()
        {
            return attempt.commit().await.map_err(database_error);
        }
        attempt.rollback().await.map_err(database_error)?;
        sqlx::query("UPDATE execution_events SET usage_pending=1 WHERE event_offset=?")
            .bind(position.1)
            .execute(&mut **tx)
            .await
            .map_err(database_error)?;
        Ok(())
    }

    pub(super) async fn retry_usage(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
        id: &str,
        generation: u64,
        offset: i64,
    ) -> TalosResult<()> {
        let row: Option<(String, i64, i64, String)> = sqlx::query_as(
            "SELECT s.binding_json,e.body_offset,e.body_bytes,e.settlement_json FROM execution_events e
             JOIN execution_sessions s USING(session_id,generation)
             WHERE e.session_id=? AND e.generation=? AND e.event_offset=? AND e.usage_pending=1",
        )
        .bind(id)
        .bind(generation as i64)
        .bind(offset)
        .fetch_optional(&mut **tx)
        .await
        .map_err(database_error)?;
        if let Some((binding, start, bytes, settlement)) = row {
            let event = self
                .read_turn_events(
                    id,
                    generation,
                    vec![super::RecordRange {
                        offset: start,
                        bytes,
                    }],
                )
                .await?
                .pop()
                .ok_or_else(conflict)?;
            self.settle_usage(
                tx,
                &decode(&binding)?,
                (generation, offset),
                &event,
                &decode(&settlement)?,
            )
            .await?;
            sqlx::query("UPDATE execution_events SET usage_pending=0 WHERE event_offset=?")
                .bind(offset)
                .execute(&mut **tx)
                .await
                .map_err(database_error)?;
        }
        Ok(())
    }

    pub(super) async fn settle_usage(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
        session: &AgentSessionContext,
        position: (u64, i64),
        event: &AgentEvent,
        settlement: &AgentExecutionSettlement,
    ) -> TalosResult<()> {
        let (generation, offset) = position;
        let request: String = sqlx::query_scalar("SELECT request_json FROM turn_admissions WHERE session_id=? AND generation=? AND turn_id=? ORDER BY first_offset LIMIT 1")
            .bind(&session.session_id).bind(generation as i64).bind(&event.identity.turn_id)
            .fetch_one(&mut **tx).await.map_err(database_error)?;
        let command: AgentExecutionCommand = decode(&request)?;
        let (_, _, model) = super::command_metadata(&command, event);
        let purpose = super::command_purpose(&command);
        let configured_timezone = self
            .profile_timezone
            .read()
            .expect("Worker usage timezone")
            .clone();
        let timezone: Option<String> = sqlx::query_scalar("SELECT timezone FROM turn_usage WHERE usage_kind='turn' AND session_id=? AND turn_id=?")
            .bind(&session.session_id).bind(&event.identity.turn_id).fetch_optional(&mut **tx).await.map_err(database_error)?;
        let timezone = timezone.unwrap_or(configured_timezone);
        let (metrics, waiting, memory) = match settlement {
            AgentExecutionSettlement::WaitingForInput { metrics } => (metrics, true, &[][..]),
            AgentExecutionSettlement::Finished {
                metrics,
                memory_usage,
                ..
            } => (metrics, false, memory_usage.as_slice()),
        };
        let user = &session.workspace.user_id;
        if purpose == agent_protocol::AgentExecutionPurpose::Compaction {
            if waiting {
                return Err(TalosError::internal(
                    "Compaction cannot wait for user input.",
                ));
            }
            if let Some(model_ref) = model {
                let recorded: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM turn_usage WHERE user_id=? AND usage_kind='compact' AND last_request_id=?)")
                    .bind(user).bind(format!("worker-compact:{}:{generation}:{offset}", session.session_id))
                    .fetch_one(&mut **tx).await.map_err(database_error)?;
                if recorded {
                    return Ok(());
                }
                let (completed_at_ms, usage_date) = date(event.occurred_at, &timezone)?;
                write::record_model_call_usage_in(
                    &mut **tx,
                    ModelCallUsageUpdate {
                        user_id: user.clone(),
                        session_id: Some(session.session_id.clone()),
                        request_id: format!(
                            "worker-compact:{}:{generation}:{offset}",
                            session.session_id
                        ),
                        kind: ModelUsageKind::Compact,
                        model_ref,
                        usage: metrics.usage.clone(),
                        usage_available: metrics.usage.is_available(),
                        timezone,
                        completed_at_ms,
                        usage_date,
                    },
                )
                .await?;
            }
            return Ok(());
        }
        for call in memory {
            let (completed_at_ms, usage_date) = date(call.completed_at, &call.timezone)?;
            write::record_model_call_usage_in(
                &mut **tx,
                ModelCallUsageUpdate {
                    user_id: user.clone(),
                    session_id: Some(session.session_id.clone()),
                    request_id: call.request_id.clone(),
                    kind: ModelUsageKind::Memory,
                    model_ref: call.model_ref.clone(),
                    usage: call.usage.clone(),
                    usage_available: call.usage.is_available(),
                    timezone: call.timezone.clone(),
                    completed_at_ms,
                    usage_date,
                },
            )
            .await?;
        }
        let stop_reason = match &event.payload {
            AgentEventPayload::TurnCompleted(outcome) => match outcome.stop_reason {
                AgentStopReason::EndTurn => StopReason::EndTurn,
                AgentStopReason::OutputLimit => StopReason::ModelOutputLimit,
                AgentStopReason::TransferUnresolved => StopReason::TransferUnresolved,
            },
            _ if waiting => StopReason::WaitingUserAction,
            _ => {
                sqlx::query(
                    "DELETE FROM turn_usage WHERE usage_kind='turn' AND session_id=? AND turn_id=?",
                )
                .bind(&session.session_id)
                .bind(&event.identity.turn_id)
                .execute(&mut **tx)
                .await
                .map_err(database_error)?;
                return Ok(());
            }
        };
        let Some(model_ref) = model else {
            return Ok(());
        };
        if waiting && metrics.usage == Default::default() {
            return Ok(());
        }
        let (completed_at_ms, usage_date) = date(event.occurred_at, &timezone)?;
        write::record_turn_usage_in(
            &mut **tx,
            TurnUsageUpdate {
                user_id: user.clone(),
                session_id: session.session_id.clone(),
                turn_id: event.identity.turn_id.clone(),
                request_id: format!("worker:{}:{generation}:{offset}", session.session_id),
                model_ref,
                usage: metrics.usage.clone(),
                usage_available: metrics.usage.is_available(),
                stop_reason,
                timezone,
                completed_at_ms,
                usage_date,
            },
        )
        .await
    }
}

fn date(seconds: i64, timezone: &str) -> TalosResult<(i64, String)> {
    let timezone = timezone.parse::<chrono_tz::Tz>().map_err(|error| {
        TalosError::internal_with_source("Invalid Worker usage timezone.", error)
    })?;
    let instant = chrono::DateTime::from_timestamp(seconds, 0)
        .ok_or_else(|| TalosError::internal("Invalid Worker usage timestamp."))?;
    Ok((
        instant.timestamp_millis(),
        instant
            .with_timezone(&timezone)
            .date_naive()
            .format("%Y-%m-%d")
            .to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::test_fixtures::{checkpoint, event, start};

    #[tokio::test]
    async fn failed_usage_does_not_block_terminal_and_recovers_once_before_clear() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("worker.sqlite");
        let store = WorkerExecutionStore::open(&path).await.unwrap();
        store.set_profile_timezone("Asia/Shanghai").unwrap();
        let binding = start(&store, "session", None, 1).await;
        let terminal = event(
            2,
            AgentEventPayload::TurnCompleted(talos_agent_api::AgentTurnCompleted {
                stop_reason: AgentStopReason::EndTurn,
            }),
        );
        let settlement = AgentExecutionSettlement::Finished {
            missing_registration: None,
            memory_usage: vec![],
            metrics: talos_agent_api::AgentRunMetrics {
                usage: talos_types::TokenUsage {
                    input_tokens: 3,
                    output_tokens: 2,
                    total_tokens: 5,
                    ..Default::default()
                },
                ..Default::default()
            },
        };
        sqlx::query("CREATE TRIGGER reject_usage BEFORE INSERT ON turn_usage BEGIN SELECT RAISE(FAIL,'usage unavailable'); END")
            .execute(&store.pool).await.unwrap();
        store
            .append(&binding, vec![terminal], &checkpoint(2), Some(settlement))
            .await
            .unwrap();
        assert!(store
            .execution_state(&binding)
            .await
            .unwrap()
            .unwrap()
            .active_turn
            .is_none());
        let offset: i64 =
            sqlx::query_scalar("SELECT event_offset FROM execution_events WHERE usage_pending=1")
                .fetch_one(&store.pool)
                .await
                .unwrap();
        sqlx::query("DROP TRIGGER reject_usage")
            .execute(&store.pool)
            .await
            .unwrap();
        let mut tx = store.pool.begin().await.unwrap();
        store
            .retry_usage(&mut tx, "session", 0, offset)
            .await
            .unwrap();
        store
            .retry_usage(&mut tx, "session", 0, offset)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        store.clear(&binding, 0).await.unwrap();
        store.pool.close().await;
        let reopened = WorkerExecutionStore::open(&path).await.unwrap();
        let rows: Vec<(String, i64, String)> =
            sqlx::query_as("SELECT user_id,total_tokens,timezone FROM turn_usage")
                .fetch_all(&reopened.pool)
                .await
                .unwrap();
        assert_eq!(rows, vec![("alice".into(), 5, "Asia/Shanghai".into())]);
    }
}
