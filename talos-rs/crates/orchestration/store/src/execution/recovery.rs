//! Reconcile interrupted journal entries under the caller's namespace or Session lock.
use agent_protocol::{AgentRunCheckpoint, AgentSessionContext};
use talos_agent_api::{AgentEventPayload, AgentTurnRef};
use talos_error::{ErrorCode, TalosError, TalosResult};

use super::{conflict, database_error, decode, SqliteExecutionStore};

// An automatic member has no interactive resume surface. A crash between
// waiting settlement and the host interrupt must still close its Turn.
const INTERRUPTED: &str = "
    SELECT s.binding_json, s.active_turn_id FROM sessions s
    JOIN turn_checkpoints c ON c.session_id=s.session_key
        AND c.generation=s.generation AND c.turn_id=s.active_turn_id
    WHERE s.binding_json IS NOT NULL AND s.active_turn_id IS NOT NULL AND (c.cancellation_requested = 1 OR EXISTS (
                  SELECT 1 FROM swarm_assignments a WHERE a.session_id=s.session_key
                    AND a.generation=s.generation AND a.assignment_id=s.active_turn_id AND a.state='running'
              ) OR COALESCE((
        SELECT json_extract(e.settlement_json, '$.type') FROM execution_events e
        WHERE e.session_id=s.session_key AND e.generation=s.generation AND e.turn_id=s.active_turn_id
        ORDER BY e.event_offset DESC LIMIT 1
    ), '') <> 'waitingForInput')";

const NEEDS_RECONCILIATION: &str = "
    s.binding_json IS NOT NULL AND s.retired = 0 AND (
        s.delivered_offset < COALESCE((
            SELECT MAX(e.event_offset) FROM execution_events e
            WHERE e.session_id = s.session_key AND e.generation = s.generation
        ), 0)
        OR EXISTS (
            SELECT 1 FROM execution_events e
            WHERE e.session_id = s.session_key AND e.generation = s.generation
              AND e.settlement_json IS NOT NULL AND e.settled = 0
        )
        OR (s.active_turn_id IS NOT NULL AND EXISTS (
            SELECT 1 FROM turn_checkpoints c
            WHERE c.session_id = s.session_key AND c.generation = s.generation
              AND c.turn_id = s.active_turn_id
              AND (c.cancellation_requested = 1 OR EXISTS (
                  SELECT 1 FROM swarm_assignments a WHERE a.session_id=s.session_key
                    AND a.generation=s.generation AND a.assignment_id=s.active_turn_id AND a.state='running'
              ) OR COALESCE((
                  SELECT CASE WHEN json_valid(e.settlement_json)
                              THEN json_extract(e.settlement_json, '$.type') END
                  FROM execution_events e
                  WHERE e.session_id = s.session_key AND e.generation = s.generation
                    AND e.turn_id = s.active_turn_id
                  ORDER BY e.event_offset DESC LIMIT 1
              ), '') <> 'waitingForInput')
        ))
    )";

impl SqliteExecutionStore {
    /// The continuation is the last key offered, even when its owner cannot reconcile it.
    /// Probe one extra row so a full final page wraps without an empty sweep.
    pub async fn sessions_needing_reconciliation(
        &self,
        after: Option<&str>,
    ) -> TalosResult<(Vec<String>, Option<String>)> {
        const PAGE_SIZE: usize = 256;
        let mut ids: Vec<String> = sqlx::query_scalar(&format!(
            "SELECT s.session_key FROM sessions s
             WHERE s.session_key > ? AND {NEEDS_RECONCILIATION}
             ORDER BY s.session_key LIMIT {}",
            PAGE_SIZE + 1
        ))
        .bind(after.unwrap_or_default())
        .fetch_all(&self.pool)
        .await
        .map_err(database_error)?;
        let next = if ids.len() > PAGE_SIZE {
            ids.truncate(PAGE_SIZE);
            ids.last().cloned()
        } else {
            None
        };
        Ok((ids, next))
    }

    pub async fn session_needs_reconciliation(&self, session_id: &str) -> TalosResult<bool> {
        sqlx::query_scalar(&format!(
            "SELECT EXISTS(SELECT 1 FROM sessions s WHERE s.session_key = ? AND {NEEDS_RECONCILIATION})"
        ))
        .bind(session_id)
        .fetch_one(&self.pool)
        .await
        .map_err(database_error)
    }

    pub async fn active_session_ids(&self) -> TalosResult<Vec<String>> {
        sqlx::query_scalar(
            "SELECT session_key FROM sessions WHERE binding_json IS NOT NULL AND retired=0 AND active_turn_id IS NOT NULL",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(database_error)
    }

    /// Persist intent under the Harness admission gate. A terminal commit wins the race.
    pub async fn request_cancellation(&self, identity: &AgentTurnRef) -> TalosResult<()> {
        sqlx::query(
            "UPDATE turn_checkpoints SET cancellation_requested=1
             WHERE session_id=? AND turn_id=? AND generation=(
                 SELECT generation FROM sessions WHERE session_key=? AND active_turn_id=?
             )",
        )
        .bind(&identity.session_id)
        .bind(&identity.turn_id)
        .bind(&identity.session_id)
        .bind(&identity.turn_id)
        .execute(&self.pool)
        .await
        .map_err(database_error)?;
        Ok(())
    }

    pub async fn is_interrupted_turn(&self, turn: &AgentTurnRef) -> TalosResult<bool> {
        sqlx::query_scalar(&format!(
            "SELECT EXISTS({INTERRUPTED} AND s.session_key=? AND s.active_turn_id=?)"
        ))
        .bind(&turn.session_id)
        .bind(&turn.turn_id)
        .fetch_one(&self.pool)
        .await
        .map_err(database_error)
    }

    pub async fn interrupted_executions(
        &self,
    ) -> TalosResult<Vec<(AgentSessionContext, AgentTurnRef, AgentRunCheckpoint)>> {
        let rows: Vec<(String, String)> = sqlx::query_as(&format!("{INTERRUPTED} LIMIT 256"))
            .fetch_all(&self.pool)
            .await
            .map_err(database_error)?;
        let mut result = Vec::with_capacity(rows.len());
        for (binding, turn) in rows {
            let context: AgentSessionContext = decode(&binding)?;
            let identity = AgentTurnRef::new(&context.session_id, turn);
            let checkpoint = self.checkpoint(&identity).await?.ok_or_else(conflict)?;
            result.push((context, identity, checkpoint));
        }
        Ok(result)
    }

    /// Only the exclusive startup owner can recover all Sessions.
    pub async fn recover_interrupted(&self) -> TalosResult<()> {
        if self.open_mode != super::OpenMode::ExclusiveInitializer {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Shared recovery requires a specific Session.",
            ));
        }
        loop {
            let batch = self.interrupted_executions().await?;
            if batch.is_empty() {
                return Ok(());
            }
            for (context, identity, checkpoint) in batch {
                self.fail_interrupted(&context, identity, checkpoint)
                    .await?;
            }
        }
    }

    /// The caller owns the Session lock and its local recovery reservation.
    /// Re-check the exact active Turn and its latest settlement under both.
    pub async fn recover_interrupted_turn(
        &self,
        context: &AgentSessionContext,
        identity: &AgentTurnRef,
        generation: u64,
    ) -> TalosResult<bool> {
        let row: Option<(String, String)> = sqlx::query_as(&format!(
            "{INTERRUPTED} AND s.session_key=? AND s.active_turn_id=? AND s.generation=?"
        ))
        .bind(&context.session_id)
        .bind(&identity.turn_id)
        .bind(i64::try_from(generation).map_err(|_| conflict())?)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?;
        if let Some((binding, _)) = row {
            // History requests carry identity. The execution runtime owns the root and definition.
            let saved: AgentSessionContext = decode(&binding)?;
            if saved.session_id != context.session_id
                || context.session_id != identity.session_id
                || saved.provider_kind != context.provider_kind
                || saved.bound_agent_id != context.bound_agent_id
                || saved.workspace.user_id != context.workspace.user_id
                || saved.workspace.workspace_id != context.workspace.workspace_id
            {
                return Err(conflict());
            }
            let checkpoint = self.checkpoint(identity).await?.ok_or_else(conflict)?;
            self.fail_interrupted(&saved, identity.clone(), checkpoint)
                .await?;
            return Ok(true);
        }
        Ok(false)
    }

    async fn fail_interrupted(
        &self,
        session: &AgentSessionContext,
        identity: AgentTurnRef,
        checkpoint: AgentRunCheckpoint,
    ) -> TalosResult<()> {
        let mut reducer =
            agent_protocol::AgentEventReducer::from_checkpoint(identity.clone(), checkpoint)?;
        let at = chrono::Utc::now().timestamp();
        let mut events = reducer.close_open_lifecycle(
            talos_agent_api::AgentMessageStatus::Cancelled,
            talos_agent_api::AgentMessageBlockStatus::Cancelled,
            at,
        )?;
        let failure = TalosError::new(
            ErrorCode::Cancelled,
            "Execution stopped before this Turn completed.",
        );
        let event = talos_agent_api::AgentEvent {
            identity,
            sequence: reducer.next_sequence(),
            occurred_at: at,
            payload: AgentEventPayload::TurnFailed(talos_agent_api::AgentTurnFailed {
                error: failure.to_api_error(),
                retryable: true,
            }),
        };
        reducer.apply(event.clone())?;
        events.push(event);
        self.append(
            session,
            events,
            &reducer.checkpoint(),
            Some(agent_protocol::AgentExecutionSettlement::Finished {
                missing_registration: None,
                memory_usage: Vec::new(),
                metrics: reducer.checkpoint().metrics.clone(),
            }),
        )
        .await
    }
}
