//! The admission, user completion and withdrawal notice form one ordered log.
//! Only completion adds a user message to the conversation checkpoint.
#[cfg(test)]
#[path = "steering_tests.rs"]
mod tests;
use super::{conflict, database_error, decode, encode, SqliteExecutionStore};
use crate::session::TimelineEventRecord;
use agent_protocol::{AgentExecutionCommand, AgentSessionContext};
use sqlx::{Sqlite, Transaction};
use talos_agent_api::{
    AgentMessage, AgentSystemNotice, SystemNoticeContent, TimelineEventPayload,
    TimelineSystemNotice, WithdrawTurnInputOutcome as Outcome, WithdrawTurnInputRequest,
    WithdrawTurnInputResponse,
};
use talos_error::{ErrorCode, TalosError, TalosResult};

impl SqliteExecutionStore {
    /// Project a whole history page at one cursor, including unconsumed terminal inputs.
    pub async fn pending_steering(
        &self,
        scope: &AgentSessionContext,
        turns: &[String],
        through: i64,
    ) -> TalosResult<Vec<AgentMessage>> {
        if scope.session_kind != talos_types::SessionKind::Standard || turns.is_empty() {
            return Ok(Vec::new());
        }
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let (generation, _) = Self::binding_snapshot(&mut tx, scope, super::BindingCheck::History)
            .await?
            .ok_or_else(conflict)?;
        let rows = pending_in(&mut tx, &scope.session_id, generation, turns, through).await?;
        tx.commit().await.map_err(database_error)?;
        Ok(rows)
    }

    pub async fn withdraw_turn_input(
        &self,
        scope: &AgentSessionContext,
        request: WithdrawTurnInputRequest,
    ) -> TalosResult<(WithdrawTurnInputResponse, Option<TimelineEventRecord>)> {
        let id = &scope.session_id;
        let turn = &request.identity.turn_id;
        let message = &request.message_id;
        if scope.session_kind != talos_types::SessionKind::Standard
            || request.identity.session_id != *id
        {
            return Err(TalosError::authorization_denied());
        }
        let _lease = self.session_gate(id)?.write_owned().await;
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        // A gateway request carries the authorized saved IDs, without the live
        // workspace root or agent definition. Lock and validate that identity
        // before inspecting receipts. Execution writers retain the exact check.
        let locked = sqlx::query(
            "UPDATE sessions SET generation=generation WHERE session_key=? AND retired=0",
        )
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(database_error)?;
        if locked.rows_affected() != 1 {
            return Err(TalosError::authorization_denied());
        }
        let (generation, active) =
            Self::binding_snapshot(&mut tx, scope, super::BindingCheck::History)
                .await?
                .ok_or_else(conflict)?;
        let generation = generation as i64;
        let saved: Option<String> = sqlx::query_scalar(
            "SELECT response_json FROM steering_withdrawals
            WHERE session_id=? AND generation=? AND client_request_id=?",
        )
        .bind(id)
        .bind(generation)
        .bind(&request.client_request_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(database_error)?;
        if let Some(saved) = saved {
            let response: WithdrawTurnInputResponse = decode(&saved)?;
            if response.identity != request.identity || response.message_id != *message {
                return Err(TalosError::new(
                    ErrorCode::IdempotencyConflict,
                    "Withdrawal request already used for another input.",
                ));
            }
            return Ok((response, None));
        }
        let status: Option<(Option<i64>,Option<i64>,i64)> = sqlx::query_as(
            "SELECT
            (SELECT t.event_seq FROM execution_events d JOIN timeline t ON t.execution_event_offset=d.event_offset
              WHERE d.session_id=?1 AND d.generation=?2 AND d.turn_id=?3 AND d.message_id=?4
              AND d.event_kind='messageCompleted' AND d.message_role='user'),
            (SELECT event_seq FROM timeline WHERE session_id=?1 AND generation=?2 AND turn_id=?3 AND notice_key='withdraw:'||?4),
            (SELECT MAX(event_seq) FROM timeline WHERE session_id=?1 AND generation=?2 AND turn_id=?3)
            FROM execution_events WHERE session_id=?1 AND generation=?2 AND turn_id=?3
              AND message_id=?4 AND event_kind='steeringSubmitted'")
            .bind(id).bind(generation).bind(turn).bind(message)
            .fetch_optional(&mut *tx).await.map_err(database_error)?;
        let mut published = None;
        let (outcome, revision) = match status {
            None => {
                return Err(TalosError::new(
                    ErrorCode::ResourceNotFound,
                    "Steering input not found.",
                ))
            }
            Some((Some(seq), _, _)) => (Outcome::AlreadyDelivered, seq),
            Some((_, Some(seq), _)) => (Outcome::AlreadyWithdrawn, seq),
            Some((_, _, seq)) if active.as_ref() != Some(turn) => (Outcome::TurnEnded, seq),
            Some(_) => {
                let notice = TimelineSystemNotice {
                    identity: request.identity.clone(),
                    occurred_at: chrono::Utc::now().timestamp(),
                    notice: AgentSystemNotice {
                        level: talos_types::TalosTimelineNoticeLevel::Info,
                        content: SystemNoticeContent::SteeringWithdrawn(message.clone()),
                    },
                };
                let (event_seq, persisted_at) = sqlx::query_as(
                    "INSERT INTO timeline(session_id,generation,turn_id,notice_key,notice_json)
                    VALUES (?,?,?,?,?) RETURNING event_seq,persisted_at",
                )
                .bind(id)
                .bind(generation)
                .bind(turn)
                .bind(format!("withdraw:{message}"))
                .bind(encode(&notice)?)
                .fetch_one(&mut *tx)
                .await
                .map_err(database_error)?;
                published = Some(TimelineEventRecord {
                    event_seq,
                    persisted_at,
                    event: TimelineEventPayload::SystemNotice(notice),
                });
                (Outcome::Withdrawn, event_seq)
            }
        };
        let response = WithdrawTurnInputResponse {
            identity: request.identity,
            message_id: request.message_id,
            outcome,
            revision,
        };
        sqlx::query("INSERT INTO steering_withdrawals(session_id,generation,client_request_id,response_json) VALUES(?,?,?,?)")
            .bind(id).bind(generation).bind(request.client_request_id).bind(encode(&response)?)
            .execute(&mut *tx).await.map_err(database_error)?;
        tx.commit().await.map_err(database_error)?;
        Ok((response, published))
    }
}

pub(super) async fn pending_in(
    tx: &mut Transaction<'_, Sqlite>,
    id: &str,
    generation: u64,
    turns: &[String],
    through: i64,
) -> TalosResult<Vec<AgentMessage>> {
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT a.request_json FROM execution_events e
         JOIN turn_admissions a ON a.session_id=e.session_id AND a.generation=e.generation
           AND a.turn_id=e.turn_id AND a.first_offset=e.event_offset
         JOIN timeline t ON t.execution_event_offset=e.event_offset
         WHERE e.session_id=?1 AND e.generation=?2 AND e.turn_id IN (SELECT value FROM json_each(?3))
           AND e.event_kind='steeringSubmitted' AND e.message_id IS NOT NULL AND t.event_seq<=?4
           AND NOT EXISTS (SELECT 1 FROM execution_events d JOIN timeline dt ON dt.execution_event_offset=d.event_offset
              WHERE d.session_id=e.session_id AND d.generation=e.generation AND d.turn_id=e.turn_id
                AND d.message_id=e.message_id AND d.event_kind='messageCompleted' AND d.message_role='user' AND dt.event_seq<=?4)
           AND NOT EXISTS (SELECT 1 FROM timeline w WHERE w.session_id=e.session_id AND w.generation=e.generation
              AND w.turn_id=e.turn_id AND w.notice_key='withdraw:'||e.message_id AND w.event_seq<=?4)
         ORDER BY e.event_offset")
        .bind(id).bind(generation as i64).bind(encode(&turns)?).bind(through)
        .fetch_all(&mut **tx).await.map_err(database_error)?;
    rows.into_iter()
        .map(|raw| match decode(&raw)? {
            AgentExecutionCommand::Input { params } => Ok(params.input),
            _ => Err(conflict()),
        })
        .collect()
}
