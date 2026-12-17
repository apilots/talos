use async_trait::async_trait;
use talos_agent_api::AgentTurnRef;
use talos_error::TalosResult;

use super::record::{
    parse_active_turn, parse_event_record, ACTIVE_TURN_QUERY, VISIBLE_EVENT_COLUMNS,
};
use super::{
    AgentActiveTurnRecord, AgentCancellationAdmission, AgentEventRecord, AgentExecutionStore,
    CommandLease, CommandReservation, IdempotencyReservation,
};
use crate::session::DatabaseSessionStore;
use crate::sqlite_helpers::StorageQueryExt;

const MAX_EVENT_READ_LIMIT: usize = 10_000;

#[async_trait]
impl AgentExecutionStore for DatabaseSessionStore {
    async fn get_agent_event_by_sequence(
        &self,
        identity: &AgentTurnRef,
        sequence: u64,
    ) -> TalosResult<Option<AgentEventRecord>> {
        let sql = format!(
            "SELECT {VISIBLE_EVENT_COLUMNS} FROM visible_agent_events WHERE session_id=? AND turn_id=? AND sequence=?"
        );
        self.storage
            .query_opt(
                &sql,
                &[
                    &identity.session_id,
                    &identity.turn_id,
                    &sequence.to_string(),
                ],
            )
            .await?
            .as_ref()
            .map(parse_event_record)
            .transpose()
    }

    async fn worker_event_cursor(
        &self,
        session_id: &str,
    ) -> TalosResult<Option<agent_protocol::AgentSessionEventCursor>> {
        super::super::worker_projection::cursor(self, session_id).await
    }
    async fn project_worker_events(
        &self,
        params: super::super::WorkerProjectionParams,
    ) -> TalosResult<super::super::WorkerProjectionCommit> {
        super::super::worker_projection::project(self, params).await
    }
    async fn pending_worker_settlements(
        &self,
        session_id: &str,
    ) -> TalosResult<Vec<super::super::WorkerSettlementRecord>> {
        super::super::worker_projection::pending(self, session_id).await
    }

    async fn begin_worker_projection_rebuild(
        &self,
        params: crate::session::WorkerProjectionRebuildParams,
    ) -> TalosResult<String> {
        super::super::worker_projection::begin_rebuild(self, params).await
    }

    async fn stage_worker_projection_rebuild(
        &self,
        request_id: &str,
        params: crate::session::WorkerProjectionParams,
    ) -> TalosResult<()> {
        super::super::worker_projection::stage_rebuild(self, request_id, params).await
    }

    async fn finish_worker_projection_rebuild(
        &self,
        request_id: &str,
    ) -> TalosResult<crate::session::WorkerProjectionRebuildResult> {
        super::super::worker_projection::finish_rebuild(self, request_id).await
    }
    async fn append_settlement_warning(
        &self,
        fact: &crate::session::WorkerSettlementRecord,
        warning: talos_agent_api::AgentSystemNotice,
    ) -> TalosResult<Option<super::TimelineEventRecord>> {
        super::notice::append_settlement_warning(self, fact, warning).await
    }

    async fn complete_worker_settlement(
        &self,
        cursor: &agent_protocol::AgentSessionEventCursor,
    ) -> TalosResult<()> {
        self.storage.execute("UPDATE worker_event_projection SET settlement_applied_at=? WHERE session_id=? AND history_generation=? AND worker_offset=? AND settlement_json <> 'null'", &[&chrono::Utc::now().timestamp().to_string(), &cursor.session_id, &cursor.generation.to_string(), &cursor.offset.to_string()]).await?;
        Ok(())
    }

    async fn complete_worker_settlement_with_notice(
        &self,
        cursor: &agent_protocol::AgentSessionEventCursor,
        notice: talos_agent_api::TimelineSystemNotice,
    ) -> TalosResult<Option<super::TimelineEventRecord>> {
        super::notice::complete_worker_settlement(self, cursor, notice).await
    }

    async fn history_generation(&self, session_id: &str) -> TalosResult<Option<u64>> {
        let rows = self
            .storage
            .query(
                "SELECT history_generation FROM sessions WHERE session_key = ?",
                &[session_id],
            )
            .await?;
        rows.first()
            .map(|row| {
                row.get_i64("history_generation")
                    .and_then(|generation| u64::try_from(generation).ok())
                    .ok_or_else(|| {
                        talos_error::TalosError::internal(
                            "Session history generation is unavailable.",
                        )
                    })
            })
            .transpose()
    }

    async fn read_automation_input_origins(
        &self,
        identities: &[AgentTurnRef],
    ) -> TalosResult<Vec<(AgentTurnRef, talos_types::AutomationInputOrigin)>> {
        self.automation_store().input_origins(identities).await
    }

    async fn read_delivery_input_ids(
        &self,
        identities: &[AgentTurnRef],
    ) -> TalosResult<Vec<(AgentTurnRef, String)>> {
        if identities.len() > 1000 {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Delivery origin queries cannot exceed 1,000 Turns.",
            ));
        }
        if identities.is_empty() {
            return Ok(Vec::new());
        }
        let requested = crate::sqlite_helpers::encode_json(&identities, "delivery data")?;
        let rows = self
            .storage
            .query(
                "SELECT session_id, turn_id, delivery_input, automation_origin_json
                 FROM visible_agent_events
                 WHERE sequence = 1
                   AND (delivery_input IS NOT NULL OR automation_origin_json IS NOT NULL)
                   AND (session_id, turn_id) IN (
                       SELECT json_extract(value, '$.sessionId'), json_extract(value, '$.turnId')
                       FROM json_each(?)
                   )",
                &[&requested],
            )
            .await?;
        let mut results = Vec::new();
        for row in rows {
            let session_id = row.get_string("session_id").ok_or_else(|| {
                talos_error::TalosError::internal("Delivery Turn session_id is missing.")
            })?;
            let turn_id = row.get_string("turn_id").ok_or_else(|| {
                talos_error::TalosError::internal("Delivery Turn turn_id is missing.")
            })?;
            let delivery_input = row.get_string("delivery_input");
            let has_automation = row.get_string("automation_origin_json").is_some();
            if delivery_input.is_some() && has_automation {
                return Err(talos_error::TalosError::internal(
                    "Turn carries conflicting automation and delivery origins.",
                ));
            }
            if let Some(delivery_id) = delivery_input {
                results.push((AgentTurnRef::new(session_id, turn_id), delivery_id));
            }
        }
        Ok(results)
    }

    fn supports_history_supplements(&self) -> bool {
        true
    }

    async fn read_terminal_history_supplement(
        &self,
        identity: &AgentTurnRef,
    ) -> TalosResult<Option<talos_agent_api::trajectory::SessionHistorySupplement>> {
        super::supplement::read_terminal(self, identity).await
    }

    async fn read_execution_payload(
        &self,
        identity: &AgentTurnRef,
        payload_id: &str,
    ) -> TalosResult<Option<String>> {
        super::supplement::read_payload(self, identity, payload_id).await
    }

    async fn append_timeline_notice(
        &self,
        notice: talos_agent_api::TimelineSystemNotice,
    ) -> TalosResult<super::TimelineEventRecord> {
        super::notice::append(self, notice).await
    }

    async fn list_timeline_events_after(
        &self,
        session_id: &str,
        after_event_seq: i64,
        limit: usize,
    ) -> TalosResult<Vec<super::TimelineEventRecord>> {
        let after = after_event_seq.to_string();
        let limit = limit.clamp(1, MAX_EVENT_READ_LIMIT).to_string();
        let sql = format!(
            "SELECT {VISIBLE_EVENT_COLUMNS} FROM visible_agent_events WHERE session_id = ? AND event_seq > ? ORDER BY event_seq ASC LIMIT ?"
        );
        self.storage
            .query(&sql, &[session_id, &after, &limit])
            .await?
            .iter()
            .map(super::notice::parse)
            .collect()
    }

    async fn get_timeline_event(
        &self,
        event_seq: i64,
    ) -> TalosResult<Option<super::TimelineEventRecord>> {
        let sql =
            format!("SELECT {VISIBLE_EVENT_COLUMNS} FROM visible_agent_events WHERE event_seq = ?");
        self.storage
            .query_opt(&sql, &[&event_seq.to_string()])
            .await?
            .as_ref()
            .map(super::notice::parse)
            .transpose()
    }

    async fn get_latest_timeline_event_seq(&self, session_id: &str) -> TalosResult<Option<i64>> {
        Ok(self
            .storage
            .query(
                "SELECT MAX(event_seq) AS event_seq FROM visible_agent_events WHERE session_id = ?",
                &[session_id],
            )
            .await?
            .first()
            .and_then(|row| row.get_i64("event_seq")))
    }

    async fn list_turn_notices(
        &self,
        identities: &[AgentTurnRef],
        through_event_seq: i64,
    ) -> TalosResult<Vec<super::TimelineEventRecord>> {
        super::notice::list(self, identities, through_event_seq).await
    }

    async fn list_unadmitted_placement_notices(
        &self,
        session_id: &str,
        after_event_seq: i64,
        through_event_seq: i64,
        high_water: i64,
    ) -> TalosResult<Vec<super::TimelineEventRecord>> {
        super::notice::unadmitted_placements(
            self,
            session_id,
            after_event_seq,
            through_event_seq,
            high_water,
        )
        .await
    }

    async fn reserve_command(
        &self,
        reservation: CommandReservation,
    ) -> TalosResult<IdempotencyReservation> {
        super::idempotency::reserve(self, reservation).await
    }

    async fn release_command(
        &self,
        lease: CommandLease,
        disposition: super::CommandRelease,
    ) -> TalosResult<()> {
        super::idempotency::release(self, lease, disposition).await
    }

    async fn begin_cancellation(
        &self,
        identity: &AgentTurnRef,
    ) -> TalosResult<AgentCancellationAdmission> {
        super::cancellation::begin(self, identity).await
    }

    async fn restore_cancellation(
        &self,
        admission: AgentCancellationAdmission,
    ) -> TalosResult<AgentActiveTurnRecord> {
        super::cancellation::restore(self, admission).await
    }

    async fn agent_turn_tail(&self, identity: &AgentTurnRef) -> TalosResult<Option<i64>> {
        let rows = self
            .storage
            .query(
                "SELECT event_seq FROM visible_agent_events
             WHERE session_id = ? AND turn_id = ? AND sequence IS NOT NULL
             ORDER BY sequence DESC LIMIT 1",
                &[&identity.session_id, &identity.turn_id],
            )
            .await?;
        Ok(rows.first().and_then(|row| row.get_i64("event_seq")))
    }

    async fn list_agent_turn_events_through(
        &self,
        identity: &AgentTurnRef,
        after_sequence: u64,
        through_event_seq: i64,
        limit: usize,
    ) -> TalosResult<Vec<AgentEventRecord>> {
        let limit = limit.clamp(1, MAX_EVENT_READ_LIMIT).to_string();
        let sql = format!(
            "SELECT {VISIBLE_EVENT_COLUMNS} FROM visible_agent_events
             WHERE session_id = ? AND turn_id = ? AND sequence > ? AND event_seq <= ?
             ORDER BY sequence ASC LIMIT ?"
        );
        let rows = self
            .storage
            .query(
                &sql,
                &[
                    identity.session_id.as_str(),
                    identity.turn_id.as_str(),
                    &after_sequence.to_string(),
                    &through_event_seq.to_string(),
                    limit.as_str(),
                ],
            )
            .await?;
        rows.iter().map(parse_event_record).collect()
    }

    async fn list_agent_events_after(
        &self,
        session_id: &str,
        after_event_seq: Option<i64>,
        limit: usize,
    ) -> TalosResult<Vec<AgentEventRecord>> {
        let after_event_seq = after_event_seq.unwrap_or_default().to_string();
        let limit = limit.clamp(1, MAX_EVENT_READ_LIMIT).to_string();
        let sql = format!(
            "SELECT {VISIBLE_EVENT_COLUMNS} FROM visible_agent_events
             WHERE session_id = ? AND event_seq > ? AND sequence IS NOT NULL
             ORDER BY event_seq ASC LIMIT ?"
        );
        let rows = self
            .storage
            .query(
                &sql,
                &[session_id, after_event_seq.as_str(), limit.as_str()],
            )
            .await?;
        rows.iter().map(parse_event_record).collect()
    }

    async fn get_agent_event(&self, event_seq: i64) -> TalosResult<Option<AgentEventRecord>> {
        let event_seq = event_seq.to_string();
        let sql = format!(
            "SELECT {VISIBLE_EVENT_COLUMNS} FROM visible_agent_events
             WHERE event_seq = ? AND sequence IS NOT NULL"
        );
        self.storage
            .query_opt(&sql, &[event_seq.as_str()])
            .await?
            .as_ref()
            .map(parse_event_record)
            .transpose()
    }

    async fn list_latest_agent_terminal_events(
        &self,
        session_id: &str,
        before_event_seq: Option<i64>,
        limit: usize,
    ) -> TalosResult<Vec<AgentEventRecord>> {
        let through_event_seq = before_event_seq
            .map_or(i64::MAX, |sequence| sequence.saturating_sub(1))
            .to_string();
        let limit = limit.clamp(1, MAX_EVENT_READ_LIMIT).to_string();
        let sql = format!(
            "SELECT {VISIBLE_EVENT_COLUMNS} FROM (
                SELECT {VISIBLE_EVENT_COLUMNS} FROM committed_agent_events
                WHERE session_id = ?1
                  AND history_generation = COALESCE((SELECT history_generation FROM sessions WHERE session_key = ?1), 0)
                  AND event_seq <= ?2
                  AND json_extract(payload_json, '$.type') IN ('turnCompleted', 'turnFailed')
                ORDER BY event_seq DESC
                LIMIT ?3
            ) AS latest_terminal_events
            ORDER BY event_seq ASC"
        );
        let rows = self
            .storage
            .query(
                &sql,
                &[session_id, through_event_seq.as_str(), limit.as_str()],
            )
            .await?;
        rows.iter().map(parse_event_record).collect()
    }

    async fn get_latest_agent_dispatch_boundary_event(
        &self,
        session_id: &str,
    ) -> TalosResult<Option<AgentEventRecord>> {
        let sql = format!(
            "SELECT {VISIBLE_EVENT_COLUMNS} FROM committed_agent_events AS e
             WHERE e.session_id = ?1
               AND e.history_generation = COALESCE((SELECT history_generation FROM sessions WHERE session_key = ?1), 0)
               AND json_extract(e.payload_json, '$.type') IN ('turnCompleted', 'turnFailed')
               AND (
                   (
                       json_extract(e.payload_json, '$.type') = 'turnFailed'
                       AND json_extract(e.payload_json, '$.data.error.code') = 'cancelled'
                   )
                   OR NOT EXISTS (
                       SELECT 1
                       FROM committed_agent_events AS s
                       WHERE s.session_id = e.session_id
                         AND s.history_generation = e.history_generation
                         AND s.turn_id = e.turn_id
                         AND s.sequence = 1
                         AND s.delivery_input IS NOT NULL
                   )
               )
             ORDER BY e.event_seq DESC
             LIMIT 1"
        );
        self.storage
            .query_opt(&sql, &[session_id])
            .await?
            .as_ref()
            .map(parse_event_record)
            .transpose()
    }

    async fn list_agent_terminal_events_after(
        &self,
        session_id: &str,
        after_event_seq: i64,
        through_event_seq: Option<i64>,
        limit: usize,
    ) -> TalosResult<Vec<AgentEventRecord>> {
        let after = after_event_seq.to_string();
        let through = through_event_seq.unwrap_or(i64::MAX).to_string();
        let limit = limit.clamp(1, MAX_EVENT_READ_LIMIT).to_string();
        let sql = format!(
            "SELECT {VISIBLE_EVENT_COLUMNS} FROM visible_agent_events
             WHERE session_id = ? AND event_seq > ? AND event_seq <= ?
               AND json_extract(payload_json, '$.type') IN ('turnCompleted', 'turnFailed')
             ORDER BY event_seq ASC LIMIT ?"
        );
        self.storage
            .query(&sql, &[session_id, &after, &through, &limit])
            .await?
            .iter()
            .map(parse_event_record)
            .collect()
    }

    async fn get_agent_terminal_event_by_initial_message(
        &self,
        session_id: &str,
        message_id: &str,
    ) -> TalosResult<Option<AgentEventRecord>> {
        let rows = self
            .storage
            .query(
                r#"
                WITH initial_turn AS (
                    SELECT message.turn_id
                    FROM visible_agent_events AS message
                    WHERE message.session_id = ?
                      AND json_extract(message.payload_json, '$.type') = 'messageCompleted'
                      AND json_extract(message.payload_json, '$.data.messageId') = ?
                      AND json_extract(message.payload_json, '$.data.role') = 'user'
                      AND NOT EXISTS (
                          SELECT 1
                          FROM visible_agent_events AS earlier
                          WHERE earlier.session_id = message.session_id
                            AND earlier.turn_id = message.turn_id
                            AND earlier.sequence < message.sequence
                            AND json_extract(earlier.payload_json, '$.type') = 'messageCompleted'
                            AND json_extract(earlier.payload_json, '$.data.role') = 'user'
                      )
                )
                SELECT terminal.event_seq, terminal.session_id, terminal.turn_id,
                       terminal.sequence, terminal.occurred_at, terminal.persisted_at,
                       terminal.payload_json
                FROM visible_agent_events AS terminal
                JOIN initial_turn ON initial_turn.turn_id = terminal.turn_id
                WHERE terminal.session_id = ?
                  AND json_extract(terminal.payload_json, '$.type')
                      IN ('turnCompleted', 'turnFailed')
                ORDER BY terminal.event_seq DESC
                LIMIT 2
                "#,
                &[session_id, message_id, session_id],
            )
            .await?;
        if rows.len() > 1 {
            return Err(talos_error::TalosError::internal(
                "initial Agent message resolves to multiple terminal Turns",
            ));
        }
        rows.first().map(parse_event_record).transpose()
    }

    async fn get_agent_active_turn(
        &self,
        session_id: &str,
    ) -> TalosResult<Option<AgentActiveTurnRecord>> {
        let rows = self.storage.query(ACTIVE_TURN_QUERY, &[session_id]).await?;
        rows.first().map(parse_active_turn).transpose()
    }
}
