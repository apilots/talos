mod dispatch;
use super::binding::{bind_execution_session, update_session_scope};
use std::sync::Arc;

use agent_protocol::{
    AgentExecutionCommand, AgentExecutionSettlement, AgentRunCheckpoint, AgentSessionContext,
    MAX_EXECUTION_EVENT_BYTES,
};
use sqlx::{Sqlite, Transaction};
use talos_agent_api::{
    trajectory::SessionHistorySupplement, AgentEvent, AgentEventPayload, AgentMessageBlockContent,
    AgentMessageStatus, AgentTurnRef,
};
use talos_error::{ErrorCode, TalosError, TalosResult};

use super::turn::{events::EventIndex, RecordRange};
use super::{conflict, database_error, decode, encode, SqliteExecutionStore};

impl SqliteExecutionStore {
    /// Commit the original input and admission facts before releasing execution.
    pub async fn admit(
        &self,
        session: &AgentSessionContext,
        command: &AgentExecutionCommand,
        events: Vec<AgentEvent>,
        checkpoint: &AgentRunCheckpoint,
    ) -> TalosResult<()> {
        let lease = Arc::new(self.session_gate(&session.session_id)?.write_owned().await);
        let first = events.first().ok_or_else(conflict)?;
        let identity = first.identity.clone();
        let input_id = super::command_key(command)?;
        let (staged_generation, ranges) = self
            .stage_events(
                session,
                &events,
                /* requires_active_turn */ false,
                lease.clone(),
            )
            .await?;
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let (generation, active) = bind_execution_session(&mut tx, session).await?;
        // A start may have passed product authorization before the merge committed.
        let unavailable: bool = sqlx::query_scalar(
            "SELECT retired OR read_only OR EXISTS (
                SELECT 1 FROM agents WHERE agent_id=? AND merged_into_agent_id IS NOT NULL
             ) FROM sessions WHERE session_key=?",
        )
        .bind(session.bound_agent_id.as_deref())
        .bind(&session.session_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(database_error)?;
        if unavailable {
            // A cancelled Swarm reservation is still private after retirement.
            if Self::is_swarm_private_on(&mut *tx, &session.session_id).await? {
                return Err(TalosError::authorization_denied());
            }
            return Err(TalosError::new(
                ErrorCode::SessionNotFound,
                "Execution Session is unavailable.",
            ));
        }
        if generation != staged_generation
            || identity.session_id != session.session_id
            || active
                .as_ref()
                .is_some_and(|turn| *turn != identity.turn_id)
        {
            return Err(conflict());
        }
        if active.is_none() && session.session_kind == talos_types::SessionKind::Standard {
            let blocked:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM worktree_operations WHERE session_id=? AND operation_id GLOB 'switch:*' AND result_json IS NULL AND 'turn_switch_'||git_operation_id<>?)")
                .bind(&session.session_id).bind(&identity.turn_id).fetch_one(&mut *tx).await.map_err(database_error)?;
            if blocked {
                return Err(TalosError::new(
                    ErrorCode::ActiveTurnRunning,
                    "A worktree switch is settling.",
                ));
            }
        }
        let is_session_send = self
            .validate_session_send(&mut tx, command, &session.session_id, generation, &input_id)
            .await?;
        if !is_session_send {
            super::command_replay::ensure_current(&mut tx, &session.session_id, &input_id).await?;
            let exists: Option<String> = sqlx::query_scalar(
                "SELECT request_json FROM turn_admissions
                 WHERE session_id = ? AND generation = ? AND input_id = ?",
            )
            .bind(&session.session_id)
            .bind(generation as i64)
            .bind(&input_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(database_error)?;
            if let Some(original) = exists {
                let error = if decode::<AgentExecutionCommand>(&original)? == *command {
                    conflict()
                } else {
                    TalosError::new(ErrorCode::IdempotencyConflict, "Execution command identity was already admitted with different input or configuration.")
                };
                return Err(error.with_source(super::command_replay::DuplicateAdmission));
            }
        }
        let origin = match command {
            AgentExecutionCommand::Run { params } => params.agent_origin.as_ref(),
            AgentExecutionCommand::Input { params } => params.agent_origin.as_ref(),
            AgentExecutionCommand::Compaction { .. } => None,
        };
        if let Some(origin) = origin {
            Self::admit_agent_input(&mut tx, origin, session, generation, &identity.turn_id)
                .await?;
        }
        let request = encode(command)?;
        if let AgentExecutionCommand::Run { params } = command {
            if session.session_kind == talos_types::SessionKind::Primary
                && params.intent != agent_protocol::AgentRunIntent::RespondUserAction
                && Self::unsettled_terminal_in(&mut tx, &session.session_id, generation).await?
            {
                return Err(TalosError::new(
                    ErrorCode::ActiveTurnRunning,
                    "Primary Session has an unsettled terminal Turn.",
                ));
            }
            if let Some(origin) = &params.automation_origin {
                super::automation::admit(&mut tx, &identity, origin).await?;
            }
            Self::register_tree_admission(&mut tx, session, &params.context, first.occurred_at)
                .await?;
            if let (
                Some(limit),
                talos_types::SessionTreeIdentity::Subagent {
                    tree_root_session_id,
                    ..
                },
            ) = (params.subagent_limit, &params.context.tree_identity)
            {
                let completed:i64=sqlx::query_scalar("SELECT COUNT(*) FROM execution_events WHERE session_id=? AND generation=? AND json_extract(settlement_json,'$.type')='finished'").bind(&session.session_id).bind(generation as i64).fetch_one(&mut *tx).await.map_err(database_error)?;
                if completed == 0 {
                    let active:i64=sqlx::query_scalar("SELECT COUNT(DISTINCT s.session_key) FROM sessions s JOIN turn_admissions a ON a.session_id=s.session_key AND a.generation=s.generation AND a.turn_id=s.active_turn_id WHERE s.active_turn_id IS NOT NULL AND json_extract(a.request_json,'$.params.context.tree_identity.tree_root_session_id')=?").bind(tree_root_session_id).fetch_one(&mut *tx).await.map_err(database_error)?;
                    if active >= i64::from(limit.get()) {
                        return Err(TalosError::new(
                            ErrorCode::SessionBudgetExceeded,
                            "This Session has reached its active child Turn limit.",
                        ));
                    }
                }
            }
        }
        Self::admit_swarm_turn(&mut tx, &identity, command).await?;
        let (first_offset, last_offset) =
            append(&mut tx, generation, &events, &ranges, None, Some(command)).await?;
        write_checkpoint(&mut tx, generation, &identity, checkpoint).await?;
        let updated = sqlx::query("UPDATE turn_checkpoints SET waiting_sequence=NULL,provider_continuation_json=NULL WHERE session_id=? AND generation=? AND turn_id=? AND cancellation_requested=0")
            .bind(&session.session_id).bind(generation as i64).bind(&identity.turn_id).execute(&mut *tx).await.map_err(database_error)?;
        if updated.rows_affected() != 1 {
            return Err(conflict());
        }
        sqlx::query("INSERT INTO turn_admissions(session_id,generation,turn_id,input_id,request_json,first_offset,last_offset) VALUES (?,?,?,?,?,?,?)")
            .bind(&session.session_id).bind(generation as i64).bind(&identity.turn_id).bind(input_id).bind(request).bind(first_offset).bind(last_offset)
            .execute(&mut *tx).await.map_err(database_error)?;
        sqlx::query("UPDATE sessions SET active_turn_id = ?,log_end=? WHERE session_key = ?")
            .bind(&identity.turn_id)
            .bind(ranges.last().copied().ok_or_else(conflict)?.end())
            .bind(&session.session_id)
            .execute(&mut *tx)
            .await
            .map_err(database_error)?;
        let event_activity = events
            .iter()
            .map(|event| event.occurred_at)
            .max()
            .unwrap_or(0);
        let scope_context = match command {
            AgentExecutionCommand::Run { params } => Some(&params.context),
            AgentExecutionCommand::Compaction { context } => Some(context.as_ref()),
            AgentExecutionCommand::Input { .. } => None,
        };
        update_session_scope(&mut tx, &session.session_id, scope_context, event_activity).await?;
        self.commit_index(tx, lease).await
    }

    /// Register a Provider-local candidate before its exact waiting fact is committed.
    /// A candidate cannot be recovered until append commits the matching event/checkpoint.
    pub async fn record_waiting_continuation(
        &self,
        session: &AgentSessionContext,
        identity: &AgentTurnRef,
        waiting_sequence: u64,
        continuation: &talos_agent_api::AgentContinuationRef,
    ) -> TalosResult<()> {
        if session.session_id != identity.session_id || continuation.opaque_id.trim().is_empty() {
            return Err(conflict());
        }
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let (generation, active) = Self::reserve_writer_binding(&mut tx, session).await?;
        if active.as_deref() != Some(identity.turn_id.as_str()) {
            return Err(conflict());
        }
        let current: Option<(i64, Option<i64>, Option<String>)> = sqlx::query_as("SELECT last_sequence,waiting_sequence,provider_continuation_json FROM turn_checkpoints WHERE session_id=? AND generation=? AND turn_id=?")
            .bind(&session.session_id).bind(generation as i64).bind(&identity.turn_id)
            .fetch_optional(&mut *tx).await.map_err(database_error)?;
        let (last_sequence, previous_sequence, previous_ref) = current.ok_or_else(conflict)?;
        let sequence = i64::try_from(waiting_sequence).map_err(|_| conflict())?;
        let encoded = encode(continuation)?;
        if sequence <= last_sequence
            || previous_sequence.is_some_and(|previous| previous >= sequence)
        {
            return if previous_sequence == Some(sequence)
                && previous_ref.as_deref() == Some(&encoded)
            {
                Ok(())
            } else {
                Err(conflict())
            };
        }
        if encoded.len() > MAX_EXECUTION_EVENT_BYTES {
            return Err(TalosError::new(
                ErrorCode::SessionBudgetExceeded,
                "Provider continuation exceeds its local checkpoint limit.",
            ));
        }
        sqlx::query("UPDATE turn_checkpoints SET waiting_sequence=?,provider_continuation_json=? WHERE session_id=? AND generation=? AND turn_id=?")
            .bind(sequence).bind(encoded).bind(&session.session_id).bind(generation as i64).bind(&identity.turn_id)
            .execute(&mut *tx).await.map_err(database_error)?;
        tx.commit().await.map_err(database_error)
    }

    async fn append_checked(
        &self,
        session: &AgentSessionContext,
        events: Vec<AgentEvent>,
        checkpoint: &AgentRunCheckpoint,
        settlement: Option<AgentExecutionSettlement>,
        steering: Option<Vec<talos_agent_api::AgentMessage>>,
    ) -> TalosResult<bool> {
        let last = events.last().ok_or_else(conflict)?;
        let terminal = last.payload.is_terminal();
        let lease = Arc::new(self.session_gate(&session.session_id)?.write_owned().await);
        let (staged_generation, ranges) = self
            .stage_events(
                session,
                &events,
                /* requires_active_turn */ true,
                lease.clone(),
            )
            .await?;
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        sqlx::query("UPDATE sessions SET log_end=? WHERE session_key = ?")
            .bind(ranges.last().copied().ok_or_else(conflict)?.end())
            .bind(&session.session_id)
            .execute(&mut *tx)
            .await
            .map_err(database_error)?;
        let (generation, active) = Self::binding(&mut tx, session).await?;
        if generation != staged_generation
            || active.as_deref() != Some(last.identity.turn_id.as_str())
        {
            return Err(conflict());
        }
        if let Some(inputs) = steering {
            if !dispatch::matches(&mut tx, generation, &last.identity, &inputs).await? {
                tx.rollback().await.map_err(database_error)?;
                return Ok(false);
            }
        }
        if matches!(
            settlement,
            Some(AgentExecutionSettlement::WaitingForInput { .. })
        ) {
            if !matches!(
                last.payload,
                talos_agent_api::AgentEventPayload::WaitingForInput(_)
            ) || checkpoint.last_sequence != last.sequence
            {
                return Err(conflict());
            }
            let stored: Option<(i64, String)> = sqlx::query_as("SELECT waiting_sequence,provider_continuation_json FROM turn_checkpoints WHERE session_id=? AND generation=? AND turn_id=? AND waiting_sequence=? AND provider_continuation_json IS NOT NULL")
                .bind(&session.session_id).bind(generation as i64).bind(&last.identity.turn_id).bind(last.sequence as i64)
                .fetch_optional(&mut *tx).await.map_err(database_error)?;
            let (_, value) = stored.ok_or_else(|| {
                TalosError::new(
                    ErrorCode::Conflict,
                    "Waiting execution fact has no matching private continuation.",
                )
            })?;
            let reference: talos_agent_api::AgentContinuationRef = decode(&value)?;
            if reference.opaque_id.trim().is_empty() {
                return Err(conflict());
            }
        } else if matches!(
            last.payload,
            talos_agent_api::AgentEventPayload::WaitingForInput(_)
        ) {
            return Err(conflict());
        }
        let (_, offset) = append(
            &mut tx,
            generation,
            &events,
            &ranges,
            settlement.clone(),
            None,
        )
        .await?;
        if let Some(settlement) = &settlement {
            self.try_usage(&mut tx, session, (generation, offset), last, settlement)
                .await?;
        }
        write_checkpoint(&mut tx, generation, &last.identity, checkpoint).await?;
        if terminal {
            sqlx::query("UPDATE turn_checkpoints SET waiting_sequence=NULL,provider_continuation_json=NULL WHERE session_id=? AND generation=? AND turn_id=?")
                .bind(&session.session_id).bind(generation as i64).bind(&last.identity.turn_id).execute(&mut *tx).await.map_err(database_error)?;
            sqlx::query(
                "UPDATE child_sessions SET last_activity=MAX(last_activity, ?) WHERE session_id=?",
            )
            .bind(last.occurred_at.saturating_mul(1000))
            .bind(&session.session_id)
            .execute(&mut *tx)
            .await
            .map_err(database_error)?;
            update_session_scope(&mut tx, &session.session_id, None, last.occurred_at).await?;
            sqlx::query("UPDATE sessions SET active_turn_id = NULL WHERE session_key = ? AND active_turn_id = ?")
                .bind(&session.session_id).bind(&last.identity.turn_id).execute(&mut *tx).await.map_err(database_error)?;
            Self::settle_swarm_turn(&mut tx, last, offset, checkpoint).await?;
        }
        if !terminal && !matches!(last.payload, AgentEventPayload::WaitingForInput(_)) {
            return self.commit_index(tx, lease).await.map(|_| true);
        }
        let signals = self.cancellations.clone();
        let terminals = self.terminals.clone();
        let identity = last.identity.clone();
        self.commit_index_then(tx, lease, move || {
            let mut signals = signals.lock().expect("Turn cancellation signals");
            if signals
                .get(&identity.session_id)
                .is_some_and(|(turn, _)| turn == &identity.turn_id)
            {
                signals.remove(&identity.session_id);
            }
            if terminal {
                let _ = terminals.send(identity);
            }
        })
        .await
        .map(|_| true)
    }

    pub async fn append_supplement(&self, supplement: SessionHistorySupplement) -> TalosResult<()> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let session_id = supplement.identity.session_id.clone();
        sqlx::query("UPDATE sessions SET generation = generation WHERE session_key = ?")
            .bind(&session_id)
            .execute(&mut *tx)
            .await
            .map_err(database_error)?;
        let value: Option<(i64, Option<String>)> = sqlx::query_as(
            "SELECT generation, active_turn_id FROM sessions WHERE session_key = ? AND binding_json IS NOT NULL",
        )
        .bind(&session_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(database_error)?;
        let (generation, active) = value.ok_or_else(conflict)?;
        if active.as_deref() != Some(supplement.identity.turn_id.as_str()) {
            return Err(conflict());
        }
        let old: Option<String> = sqlx::query_scalar("SELECT supplement_json FROM session_history_supplements WHERE session_id = ? AND generation = ? AND turn_id = ?")
            .bind(&session_id).bind(generation).bind(&supplement.identity.turn_id).fetch_optional(&mut *tx).await.map_err(database_error)?;
        let merged = match old {
            Some(value) => super::supplement_merge::append(decode(&value)?, supplement)?,
            None => super::supplement_merge::append_empty(supplement)?,
        };
        let body = encode(&merged)?;
        let mut metadata = merged.clone();
        metadata.payloads.clear();
        if body.len() > 32 * 1024 * 1024
            || encode(&metadata)?.len() > agent_protocol::MAX_EXECUTION_CAPTURE_BYTES
        {
            return Err(TalosError::new(
                ErrorCode::SessionBudgetExceeded,
                "Execution capture exceeds its bounded recording limit.",
            ));
        }
        sqlx::query("INSERT INTO session_history_supplements(session_id,generation,turn_id,supplement_json) VALUES (?,?,?,?) ON CONFLICT(session_id,generation,turn_id) DO UPDATE SET supplement_json = excluded.supplement_json")
            .bind(&session_id).bind(generation).bind(&merged.identity.turn_id).bind(body).execute(&mut *tx).await.map_err(database_error)?;
        tx.commit().await.map_err(database_error)
    }

    /// Remove payloads atomically while retaining the generation fence.
    pub async fn clear(
        &self,
        session: &AgentSessionContext,
        expected_generation: u64,
    ) -> TalosResult<()> {
        self.reset(session, Some(expected_generation)).await
    }

    /// Keep a durable retirement fence after deleting execution payloads.
    pub async fn retire(&self, session: &AgentSessionContext) -> TalosResult<()> {
        self.reset(session, None).await
    }

    async fn reset(
        &self,
        session: &AgentSessionContext,
        expected_generation: Option<u64>,
    ) -> TalosResult<()> {
        let retire = expected_generation.is_none();
        let lease = Arc::new(self.session_gate(&session.session_id)?.write_owned().await);
        self.reclaim_session_log(&session.session_id, lease.clone())
            .await?;
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        sqlx::query("UPDATE sessions SET generation = generation WHERE session_key = ?")
            .bind(&session.session_id)
            .execute(&mut *tx)
            .await
            .map_err(database_error)?;
        let (generation, active) = bind_execution_session(&mut tx, session).await?;
        let (retired, log_end): (bool, i64) =
            sqlx::query_as("SELECT retired,log_end FROM sessions WHERE session_key=?")
                .bind(&session.session_id)
                .fetch_one(&mut *tx)
                .await
                .map_err(database_error)?;
        if retired {
            return if retire {
                Ok(())
            } else {
                Err(TalosError::new(
                    ErrorCode::SessionNotFound,
                    "Execution Session was permanently deleted.",
                ))
            };
        }
        if let Some(expected) = expected_generation.filter(|expected| generation != *expected) {
            return if generation == expected.saturating_add(1) && active.is_none() && log_end == 0 {
                Ok(())
            } else {
                Err(TalosError::new(
                    ErrorCode::EventCursorExpired,
                    "Execution clear targets another Session generation.",
                ))
            };
        }
        if active.is_some() {
            return Err(TalosError::new(
                ErrorCode::ActiveTurnRunning,
                "Execution Session must be idle before clearing execution history.",
            ));
        }
        super::usage::ensure_settled(&mut tx, &session.session_id, generation).await?;
        if session.session_kind != talos_types::SessionKind::Standard {
            sqlx::query("UPDATE agent_operations SET state=CASE WHEN purpose IN ('request','work')
                   THEN 'detached' ELSE 'stopped' END WHERE state IN ('pending','admitted')
                 AND (target_session=? OR source_offset IN (SELECT event_offset FROM execution_events
                        WHERE session_id=? AND generation=?))")
                .bind(&session.session_id).bind(&session.session_id).bind(generation as i64)
                .execute(&mut *tx).await.map_err(database_error)?;
        }
        Self::close_source_swarms(&mut tx, &session.session_id, generation).await?;
        // A failed product clear may be followed by deletion. Retire that already
        // cleared generation in place so another failed product commit remains
        // within the same exact next-generation retry fence.
        let generation_increment = if retire && generation > 0 {
            let has_payloads: i64 = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM execution_events WHERE session_id=?) OR EXISTS(SELECT 1 FROM turn_admissions WHERE session_id=?) OR EXISTS(SELECT 1 FROM turn_checkpoints WHERE session_id=?) OR EXISTS(SELECT 1 FROM session_history_supplements WHERE session_id=?)",
            ).bind(&session.session_id).bind(&session.session_id).bind(&session.session_id)
                .bind(&session.session_id).fetch_one(&mut *tx).await.map_err(database_error)?;
            i64::from(has_payloads != 0)
        } else {
            1
        };
        if !retire {
            let (binding_json, initial): (String, Option<String>) = sqlx::query_as(
                "SELECT binding_json,initial_statistics FROM sessions WHERE session_key=?",
            )
            .bind(&session.session_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(database_error)?;
            let now = chrono::Utc::now();
            let statistics = agent_protocol::SessionStatistics {
                created_at: super::catalog::initial_statistics(initial)?.created_at,
                last_activity: now.timestamp_millis() as u64,
                ..Default::default()
            };
            let saved = sqlx::query(
                "UPDATE sessions SET title='',initial_statistics=?
                 WHERE session_key=? AND COALESCE(workspace_user_id,user_id)=? AND provider_kind=? AND kind=?",
            )
            .bind(super::catalog::encode_initial_statistics(&statistics)?)
            .bind(&session.session_id)
            .bind(&session.workspace.user_id)
            .bind(session.provider_kind.as_str())
            .bind(session.session_kind.as_str())
            .execute(&mut *tx)
            .await
            .map_err(database_error)?;
            if saved.rows_affected() != 1 {
                return Err(TalosError::authorization_denied());
            }
            if let Some(mut scope) = super::session_list::resolve_session_scope(
                &mut *tx,
                &session.session_id,
                &binding_json,
                generation as i64,
                None,
            )
            .await?
            {
                scope.last_activity = now.timestamp();
                sqlx::query("UPDATE sessions SET binding_json = json_set(binding_json, '$._execution_scope', json(?)) WHERE session_key = ?")
                    .bind(encode(&scope)?).bind(&session.session_id).execute(&mut *tx).await.map_err(database_error)?;
            }
            sqlx::query(
                "INSERT OR IGNORE INTO cleared_session_inputs(input_id)
                 SELECT input_id FROM turn_admissions WHERE session_id=?
                 AND json_type(request_json,'$.params.session_input')='object'
                 UNION ALL SELECT json_array(session_id,input_id) FROM turn_admissions WHERE session_id=?1
                 AND json_type(request_json,'$.params.command')='object'",
            )
            .bind(&session.session_id)
            .execute(&mut *tx)
            .await
            .map_err(database_error)?;
            // Admissions disappear on clear. Keep only launch settings for ordinary
            // primary Sessions. An empty generation leaves the prior settings intact.
            if let Some(context) =
                super::session_send::latest_context(&mut *tx, &session.session_id, generation)
                    .await?
            {
                sqlx::query(
                    "UPDATE sessions SET binding_json=json_set(binding_json, '$._cleared_context',
                        json_remove(?, '$.session', '$.turn_id', '$.history_cursor', '$.model'))
                     WHERE session_key=?
                       AND NOT EXISTS (SELECT 1 FROM automation_sessions a WHERE a.session_id=sessions.session_key)
                       AND NOT EXISTS (SELECT 1 FROM child_sessions c WHERE c.session_id=sessions.session_key)",
                )
                .bind(context).bind(&session.session_id)
                .execute(&mut *tx).await.map_err(database_error)?;
            }
        }
        for table in [
            "timeline",
            "execution_events",
            "steering_withdrawals",
            "turn_admissions",
            "turn_checkpoints",
            "session_history_supplements",
            "dream_formations",
            "dream_cursors",
            "session_title_results",
        ] {
            sqlx::query(&format!("DELETE FROM {table} WHERE session_id = ?"))
                .bind(&session.session_id)
                .execute(&mut *tx)
                .await
                .map_err(database_error)?;
        }
        super::native_bindings::delete_bindings_on_reset(&mut tx, session, retire).await?;
        if !retire {
            // Definitions outlive history, but references granting authority
            // to a particular invocation end with its generation.
            sqlx::query(
                "UPDATE automation_definitions SET activation_turn_id=NULL,
                activation_call_id=NULL,pending_turn_id=NULL WHERE session_id=?",
            )
            .bind(&session.session_id)
            .execute(&mut *tx)
            .await
            .map_err(database_error)?;
        }
        if retire {
            sqlx::query("UPDATE sessions SET binding_json=json_remove(binding_json, '$._cleared_context') WHERE session_key=?")
                .bind(&session.session_id).execute(&mut *tx).await.map_err(database_error)?;
            for table in [
                "automation_sessions",
                "worktree_bindings",
                "worktree_operations",
            ] {
                sqlx::query(&format!("DELETE FROM {table} WHERE session_id=?"))
                    .bind(&session.session_id)
                    .execute(&mut *tx)
                    .await
                    .map_err(database_error)?;
            }
            sqlx::query("DELETE FROM child_tree_owners WHERE root_id=?")
                .bind(&session.session_id)
                .execute(&mut *tx)
                .await
                .map_err(database_error)?;
            sqlx::query("DELETE FROM child_sessions WHERE session_id=? OR root_id=?")
                .bind(&session.session_id)
                .bind(&session.session_id)
                .execute(&mut *tx)
                .await
                .map_err(database_error)?;
        }
        sqlx::query("UPDATE sessions SET generation = generation + ?, memory_processed_until = 0, dream_ready_offset = 0, retired = ?, retired_log_generation=?,log_end=0 WHERE session_key = ?")
            .bind(generation_increment).bind(i64::from(retire)).bind(generation as i64).bind(&session.session_id).execute(&mut *tx).await.map_err(database_error)?;
        self.commit_index(tx, lease.clone()).await?;
        self.reclaim_session_log(&session.session_id, lease).await
    }
}

async fn append(
    tx: &mut Transaction<'_, Sqlite>,
    generation: u64,
    events: &[AgentEvent],
    ranges: &[RecordRange],
    mut settlement: Option<AgentExecutionSettlement>,
    admission: Option<&AgentExecutionCommand>,
) -> TalosResult<(i64, i64)> {
    let first = events.first().ok_or_else(conflict)?;
    let previous: Option<i64> = sqlx::query_scalar("SELECT MAX(sequence) FROM execution_events WHERE session_id = ? AND generation = ? AND turn_id = ?")
        .bind(&first.identity.session_id).bind(generation as i64).bind(&first.identity.turn_id).fetch_one(&mut **tx).await.map_err(database_error)?;
    let mut sequence = previous.unwrap_or(0) as u64;
    let mut automation_pending = false;
    let execution_purpose = match admission {
        Some(command) => super::command_purpose(command),
        None => {
            // The original admission and any Tool activation are final under the same
            // writer transaction that seals the terminal event. A later clear cannot
            // change the notice delivered by replay.
            let (request, activated, loop_created) = sqlx::query_as::<_, (String, bool, bool)>(
                "SELECT request_json, activated_goal_json IS NOT NULL,
                 CASE WHEN ? THEN EXISTS(SELECT 1 FROM automation_definitions d
                     WHERE d.session_id=a.session_id AND d.activation_turn_id=a.turn_id) ELSE 0 END
                 FROM turn_admissions a WHERE session_id=? AND generation=? AND turn_id=? ORDER BY first_offset LIMIT 1",
            ).bind(settlement.is_some())
            .bind(&first.identity.session_id).bind(generation as i64).bind(&first.identity.turn_id)
            .fetch_optional(&mut **tx).await.map_err(database_error)?
            .ok_or_else(||TalosError::internal("Execution event admission is missing."))?;
            let command = decode::<AgentExecutionCommand>(&request)?;
            let purpose = super::command_purpose(&command);
            let bound = activated
                || matches!(
                    &command, AgentExecutionCommand::Run { params } if params.automation_origin.is_some()
                );
            automation_pending = bound || loop_created;
            if let Some(AgentExecutionSettlement::Finished {
                missing_registration,
                ..
            }) = &mut settlement
            {
                *missing_registration = if !bound
                    && matches!(
                        events.last().map(|e| &e.payload),
                        Some(AgentEventPayload::TurnCompleted(_))
                    ) {
                    super::automation::missing_registration(command, loop_created)
                } else {
                    None
                };
            }
            purpose
        }
    };
    let mut first_offset = 0;
    let mut last_offset = 0;
    for (index, (event, range)) in events.iter().zip(ranges).enumerate() {
        if event.identity != first.identity || event.sequence != sequence + 1 {
            return Err(conflict());
        }
        let terminal_metadata = (index + 1 == events.len())
            .then_some(settlement.as_ref())
            .flatten();
        if event.payload.is_terminal()
            && !matches!(
                terminal_metadata,
                Some(AgentExecutionSettlement::Finished { .. })
            )
        {
            return Err(conflict());
        }
        let (command, automation_input, execution_model) = admission
            .map(|command| super::command_metadata(command, event))
            .unwrap_or_default();
        let history_supplement = if event.payload.is_terminal() {
            let stored:Option<String>=sqlx::query_scalar("SELECT supplement_json FROM session_history_supplements WHERE session_id=? AND generation=? AND turn_id=?").bind(&event.identity.session_id).bind(generation as i64).bind(&event.identity.turn_id).fetch_optional(&mut **tx).await.map_err(database_error)?;
            let mut capture = stored
                .as_deref()
                .map(decode::<SessionHistorySupplement>)
                .transpose()?
                .map(|mut capture| {
                    capture.payloads.clear();
                    capture
                });
            let inputs =
                super::session_send::read_session_inputs(tx, &event.identity, generation).await?;
            if !inputs.is_empty() {
                capture
                    .get_or_insert_with(|| SessionHistorySupplement {
                        identity: event.identity.clone(),
                        clock_segments: vec![],
                        requests: vec![],
                        tools: vec![],
                        payloads: Default::default(),
                        session_inputs: vec![],
                    })
                    .session_inputs = inputs;
            }
            capture
        } else {
            None
        };
        let fact = agent_protocol::AgentCommittedEvent {
            execution_purpose,
            history_supplement,
            execution_model,
            cursor: agent_protocol::AgentSessionEventCursor {
                session_id: event.identity.session_id.clone(),
                generation,
                offset: i64::MAX,
            },
            event: event.clone(),
            settlement: terminal_metadata.cloned(),
            command,
            automation_input,
        };
        if encode(&fact)?.len() > MAX_EXECUTION_EVENT_BYTES {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Agent event exceeds the bounded execution event limit.",
            ));
        }
        let offset = index_event(tx, generation, &fact, range, automation_pending).await?;
        if execution_purpose == agent_protocol::AgentExecutionPurpose::Turn
            && matches!(
                terminal_metadata,
                Some(AgentExecutionSettlement::Finished { .. })
            )
        {
            sqlx::query("UPDATE sessions SET dream_ready_offset=MAX(dream_ready_offset,?) WHERE session_key=?")
                .bind(offset).bind(&event.identity.session_id)
                .execute(&mut **tx).await.map_err(database_error)?;
        }
        if let AgentEventPayload::MessageCompleted(message) = &event.payload {
            for block in &message.blocks {
                let (call_id, tool_name) = match &block.content {
                    AgentMessageBlockContent::ToolCall(call) => (&call.call_id, None),
                    AgentMessageBlockContent::ToolResult(result) if !result.is_error => {
                        (&result.call_id, Some(&result.tool_name))
                    }
                    _ => continue,
                };
                sqlx::query("INSERT OR IGNORE INTO agent_event_tools(event_offset,call_id,is_result,successful_tool_name) VALUES (?,?,?,?)")
                    .bind(offset).bind(call_id).bind(tool_name.is_some()).bind(tool_name)
                    .execute(&mut **tx).await.map_err(database_error)?;
            }
        }
        if first_offset == 0 {
            first_offset = offset;
        }
        last_offset = offset;
        sequence = event.sequence;
    }
    Ok((first_offset, last_offset))
}

pub(super) async fn index_event(
    tx: &mut Transaction<'_, Sqlite>,
    generation: u64,
    fact: &agent_protocol::AgentCommittedEvent,
    range: &RecordRange,
    automation_pending: bool,
) -> TalosResult<i64> {
    let event = &fact.event;
    let metadata = EventIndex::from(event);
    let terminal_metadata = fact.settlement.as_ref();
    let capture_json = fact.history_supplement.as_ref().map(encode).transpose()?;
    sqlx::query_scalar("INSERT INTO execution_events(session_id,generation,turn_id,sequence,body_offset,body_bytes,event_kind,message_id,message_role,has_title_text,settlement_json,capture_json,automation_pending) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?) RETURNING event_offset")
            .bind(&event.identity.session_id).bind(generation as i64).bind(&event.identity.turn_id).bind(event.sequence as i64)
            .bind(range.offset).bind(range.bytes).bind(metadata.kind).bind(metadata.message_id).bind(metadata.role).bind(metadata.has_title_text)
            .bind(terminal_metadata.map(encode).transpose()?).bind(capture_json).bind(terminal_metadata.is_some() && automation_pending).fetch_one(&mut **tx).await.map_err(database_error)
}

pub(super) async fn write_checkpoint(
    tx: &mut Transaction<'_, Sqlite>,
    generation: u64,
    identity: &AgentTurnRef,
    checkpoint: &AgentRunCheckpoint,
) -> TalosResult<()> {
    // Every committed open snapshot must still fit its later complete closure event.
    // Reject an overflowing update before replacing the last safe checkpoint.
    if encode(&checkpoint.metrics)?.len()
        > MAX_EXECUTION_EVENT_BYTES - agent_protocol::MAX_EXECUTION_CAPTURE_BYTES - 16 * 1024
    {
        return Err(TalosError::new(
            ErrorCode::SessionBudgetExceeded,
            "Agent metrics exceed the bounded terminal snapshot limit.",
        ));
    }
    for message in checkpoint
        .messages
        .iter()
        .filter(|message| message.status == AgentMessageStatus::InProgress)
    {
        if encode(message)?.len() > MAX_EXECUTION_EVENT_BYTES - 16 * 1024 {
            return Err(TalosError::new(
                ErrorCode::SessionBudgetExceeded,
                "Agent message exceeds the bounded execution snapshot limit.",
            ));
        }
    }
    sqlx::query("INSERT INTO turn_checkpoints(session_id,generation,turn_id,last_sequence,metrics_json) VALUES (?,?,?,?,?) ON CONFLICT(session_id,generation,turn_id) DO UPDATE SET last_sequence=excluded.last_sequence,metrics_json=excluded.metrics_json")
        .bind(&identity.session_id).bind(generation as i64).bind(&identity.turn_id).bind(checkpoint.last_sequence as i64).bind(encode(&checkpoint.metrics)?).execute(&mut **tx).await.map_err(database_error)?;
    Ok(())
}
