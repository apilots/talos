use async_trait::async_trait;
use talos_agent_api::AgentTurnRef;
use talos_error::TalosResult;

use super::record::{
    parse_active_turn, parse_event_record, ACTIVE_TURN_QUERY, VISIBLE_EVENT_COLUMNS,
};
use super::{
    AgentActiveTurnRecord, AgentEventRecord, AgentExecutionStore, CommandLease, CommandReservation,
    IdempotencyReservation,
};
use crate::session::DatabaseSessionStore;
use crate::sqlite_helpers::{StorageQueryExt, StorageRowExt};

const MAX_EVENT_READ_LIMIT: usize = 10_000;

#[async_trait]
impl AgentExecutionStore for DatabaseSessionStore {
    async fn worker_event_cursor(
        &self,
        session_id: &str,
    ) -> TalosResult<Option<agent_protocol::AgentSessionEventCursor>> {
        super::super::worker_projection::cursor(self, session_id, None).await
    }
    async fn cursor_before_event(
        &self,
        identity: &AgentTurnRef,
        sequence: u64,
    ) -> TalosResult<Option<agent_protocol::AgentSessionEventCursor>> {
        super::super::worker_projection::cursor(
            self,
            &identity.session_id,
            Some((&identity.turn_id, sequence)),
        )
        .await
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
        self.storage.execute("UPDATE worker_event_projection SET usage_json=NULL,memory_usage_json=NULL,registration_warning=NULL,settlement_applied_at=? WHERE session_id=? AND history_generation=? AND worker_offset=? AND settlement_kind IS NOT NULL", &[&chrono::Utc::now().timestamp().to_string(), &cursor.session_id, &cursor.generation.to_string(), &cursor.offset.to_string()]).await?;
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

    async fn read_session_inputs(
        &self,
        turns: &[AgentTurnRef],
    ) -> TalosResult<Vec<(AgentTurnRef, Vec<talos_types::SessionHistoryInput>)>> {
        super::supplement::read_session_inputs(self, turns).await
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
            "SELECT {VISIBLE_EVENT_COLUMNS} FROM visible_agent_events WHERE session_id = ? AND event_seq > ? AND payload_json <> 'null' ORDER BY event_seq ASC LIMIT ?"
        );
        self.storage
            .query(&sql, &[session_id, &after, &limit])
            .await?
            .iter()
            .map(super::notice::parse)
            .collect()
    }

    async fn timeline_positions(
        &self,
        session_id: Option<&str>,
        after: i64,
        limit: usize,
    ) -> TalosResult<Vec<super::TimelinePosition>> {
        let predicate = if session_id.is_some() {
            "session_id=?1 AND event_seq>?2"
        } else {
            "event_seq=?2"
        };
        let sql = format!(
            "SELECT event_seq,session_id,turn_id,sequence,occurred_at,persisted_at,
            CASE WHEN sequence IS NULL THEN payload_json END AS payload_json,
            json_extract(payload_json,'$.type') IN ('turnCompleted','turnFailed') AS terminal
            FROM visible_agent_events WHERE {predicate} ORDER BY event_seq LIMIT ?3"
        );
        let rows = self
            .storage
            .query(
                &sql,
                &[
                    session_id.unwrap_or(""),
                    &after.to_string(),
                    &limit.clamp(1, MAX_EVENT_READ_LIMIT).to_string(),
                ],
            )
            .await?;
        const ERR: &str = "Invalid Timeline position.";
        rows.iter()
            .map(|row| {
                let sequence = row.get_i64("sequence");
                Ok(super::TimelinePosition {
                    identity: AgentTurnRef::new(
                        row.req_str("session_id", ERR)?,
                        row.req_str("turn_id", ERR)?,
                    ),
                    sequence: sequence.map(|_| row.req_u64("sequence", ERR)).transpose()?,
                    terminal: row.bool_col("terminal"),
                    notice: sequence
                        .is_none()
                        .then(|| super::notice::parse(row))
                        .transpose()?,
                    event_seq: row.req_i64("event_seq", ERR)?,
                    persisted_at: row.req_i64("persisted_at", ERR)?,
                })
            })
            .collect()
    }

    async fn get_timeline_event(
        &self,
        event_seq: i64,
    ) -> TalosResult<Option<super::TimelineEventRecord>> {
        let sql =
            format!("SELECT {VISIBLE_EVENT_COLUMNS} FROM visible_agent_events WHERE event_seq = ? AND payload_json <> 'null'");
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
             WHERE session_id = ? AND turn_id = ? AND sequence > ? AND event_seq <= ? AND payload_json <> 'null'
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

    #[cfg(any(test, feature = "test-support"))]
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
             WHERE session_id = ? AND event_seq > ? AND sequence IS NOT NULL AND payload_json <> 'null'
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

    #[cfg(any(test, feature = "test-support"))]
    async fn get_agent_event(&self, event_seq: i64) -> TalosResult<Option<AgentEventRecord>> {
        let event_seq = event_seq.to_string();
        let sql = format!(
            "SELECT {VISIBLE_EVENT_COLUMNS} FROM visible_agent_events
             WHERE event_seq = ? AND sequence IS NOT NULL AND payload_json <> 'null'"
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

    async fn get_agent_active_turn(
        &self,
        session_id: &str,
    ) -> TalosResult<Option<AgentActiveTurnRecord>> {
        let rows = self.storage.query(ACTIVE_TURN_QUERY, &[session_id]).await?;
        rows.first().map(parse_active_turn).transpose()
    }
}
