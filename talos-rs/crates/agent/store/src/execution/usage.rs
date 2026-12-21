//! Usage and the execution settlement commit together; copied history never enters this path.
use agent_protocol::{AgentExecutionCommand, AgentExecutionSettlement, AgentSessionContext};
use sqlx::{Sqlite, Transaction};
use talos_agent_api::{AgentEvent, AgentEventPayload, AgentStopReason};
use talos_error::{TalosError, TalosResult};
use talos_types::{ModelUsageKind, StopReason};

use super::{conflict, database_error, decode, WorkerExecutionStore};
use crate::profile::{write, ModelCallUsageUpdate, TurnUsageUpdate};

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
        let changed = sqlx::query("UPDATE sessions SET memory_processed_until = ? WHERE session_id = ? AND memory_processed_until = ? AND ? <= COALESCE((SELECT MAX(event_offset) FROM agent_events WHERE session_id = ? AND generation = sessions.generation),0)")
            .bind(next).bind(session_id).bind(expected).bind(next).bind(session_id).execute(&self.pool).await.map_err(database_error)?.rows_affected();
        if changed != 1 {
            return Err(conflict());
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
        let timezone = self
            .profile_timezone
            .read()
            .expect("Worker usage timezone")
            .clone();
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
                let (completed_at_ms, usage_date) = date(event.occurred_at, &timezone)?;
                write::record_model_call_usage_in(
                    tx,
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
                tx,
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
                sqlx::query("DELETE FROM profile_turn_usage WHERE usage_kind='turn' AND session_id=? AND turn_id=?")
                    .bind(&session.session_id).bind(&event.identity.turn_id).execute(&mut **tx).await.map_err(database_error)?;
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
            tx,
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
    async fn terminal_usage_commits_atomically_and_survives_clear_and_restart() {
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
        sqlx::query("CREATE TRIGGER reject_usage BEFORE INSERT ON profile_turn_usage BEGIN SELECT RAISE(FAIL,'usage unavailable'); END")
            .execute(&store.pool).await.unwrap();
        assert!(store
            .append(
                &binding,
                vec![terminal.clone()],
                &checkpoint(2),
                Some(settlement.clone())
            )
            .await
            .is_err());
        assert!(store
            .execution_state(&binding)
            .await
            .unwrap()
            .unwrap()
            .active_turn
            .is_some());
        sqlx::query("DROP TRIGGER reject_usage")
            .execute(&store.pool)
            .await
            .unwrap();
        store
            .append(&binding, vec![terminal], &checkpoint(2), Some(settlement))
            .await
            .unwrap();
        store.clear(&binding, 0).await.unwrap();
        store.pool.close().await;
        let reopened = WorkerExecutionStore::open(&path).await.unwrap();
        let rows: Vec<(String, i64, String)> =
            sqlx::query_as("SELECT user_id,total_tokens,timezone FROM profile_turn_usage")
                .fetch_all(&reopened.pool)
                .await
                .unwrap();
        assert_eq!(rows, vec![("alice".into(), 5, "Asia/Shanghai".into())]);
    }
}
