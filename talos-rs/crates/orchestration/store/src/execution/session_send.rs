//! Session sends are ordinary admissions. Clear retains only the input key.
use super::{
    database_error, decode, encode, ExecutionCommandKey, RecordRange, SqliteExecutionStore,
};
use agent_protocol::{AgentContext, AgentExecutionCommand, SessionInputOrigin};
use sqlx::{Sqlite, Transaction};
use talos_agent_api::{ActiveTurnState, AgentMessage};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{AgentTurnRef, SessionHistoryInput};

pub(super) async fn read_session_inputs(
    tx: &mut Transaction<'_, Sqlite>,
    turn: &AgentTurnRef,
    generation: u64,
) -> TalosResult<Vec<SessionHistoryInput>> {
    let rows:Vec<String>=sqlx::query_scalar("SELECT json_extract(request_json,'$.params.session_input.history') FROM turn_admissions
      WHERE session_id=? AND generation=? AND turn_id=? AND json_type(request_json,'$.params.session_input')='object'
      ORDER BY first_offset").bind(&turn.session_id).bind(generation as i64).bind(&turn.turn_id).fetch_all(&mut **tx).await.map_err(database_error)?;
    rows.iter().map(|row| decode(row)).collect()
}

pub(super) async fn latest_context<'e>(
    executor: impl sqlx::Executor<'e, Database = Sqlite>,
    id: &str,
    generation: u64,
) -> TalosResult<Option<String>> {
    sqlx::query_scalar(
        "SELECT CASE json_extract(request_json, '$.type')
            WHEN 'run' THEN json_extract(request_json, '$.params.context')
            WHEN 'compaction' THEN json_extract(request_json, '$.context')
         END FROM turn_admissions
         WHERE session_id=? AND generation=?
           AND json_extract(request_json,'$.type') IN ('run','compaction')
         ORDER BY first_offset DESC LIMIT 1",
    )
    .bind(id)
    .bind(generation as i64)
    .fetch_optional(executor)
    .await
    .map_err(database_error)
}

impl SqliteExecutionStore {
    /// Recover the settings committed with the child's last admitted Turn.
    pub async fn side_context(&self, id: &str, root: &str) -> TalosResult<AgentContext> {
        let context = self
            .session_send_context(id, self.current_generation(id).await?)
            .await?;
        if context.tree_identity.tree_root_session_id() != Some(root)
            || context.tree_identity.side().is_none()
        {
            return Err(TalosError::authorization_denied());
        }
        Ok(context)
    }

    pub async fn session_send_context(
        &self,
        id: &str,
        generation: u64,
    ) -> TalosResult<AgentContext> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        if Self::is_swarm_private_on(&mut *tx, id).await? {
            return Err(TalosError::authorization_denied());
        }
        if let Some(raw) = latest_context(&mut *tx, id, generation).await? {
            return decode(&raw);
        }
        let raw: Option<String> = sqlx::query_scalar(
            "SELECT json_set(json_extract(binding_json, '$._cleared_context'),
                        '$.session', json_remove(binding_json, '$._cleared_context', '$._execution_scope'),
                        '$.turn_id', '')
             FROM sessions WHERE session_key=? AND generation=? AND retired=0 AND binding_json IS NOT NULL
               AND json_type(binding_json, '$._cleared_context')='object'",
        )
        .bind(id)
        .bind(generation as i64)
        .fetch_optional(&mut *tx)
        .await
        .map_err(database_error)?;
        decode(&raw.ok_or_else(TalosError::authorization_denied)?)
    }

    pub async fn session_forward_message(
        &self,
        turn: &AgentTurnRef,
        generation: u64,
        id: &str,
    ) -> TalosResult<AgentMessage> {
        let _reader = self.session_gate(&turn.session_id)?.read_owned().await;
        let row:Option<(i64,i64)>=sqlx::query_as("SELECT body_offset,body_bytes FROM execution_events e
            WHERE session_id=? AND generation=? AND turn_id=? AND message_id=? AND event_kind='messageCompleted'
            AND NOT EXISTS (SELECT 1 FROM swarm_private_sessions WHERE session_id=e.session_id)
            AND EXISTS (SELECT 1 FROM execution_events t WHERE t.session_id=e.session_id AND t.generation=e.generation
            AND t.turn_id=e.turn_id AND json_extract(t.settlement_json,'$.type')='finished') LIMIT 1")
            .bind(&turn.session_id).bind(generation as i64).bind(&turn.turn_id).bind(id)
            .fetch_optional(&self.pool).await.map_err(database_error)?;
        let (offset, bytes) = row.ok_or_else(TalosError::authorization_denied)?;
        self.read_history_messages(turn, generation, vec![RecordRange { offset, bytes }])
            .await?
            .pop()
            .ok_or_else(TalosError::authorization_denied)
    }

    /// Includes every appended send in the Turn, even after a user-action resume.
    pub async fn session_origins(
        &self,
        turn: &AgentTurnRef,
        generation: u64,
    ) -> TalosResult<Vec<SessionInputOrigin>> {
        let rows:Vec<String>=sqlx::query_scalar("SELECT json_extract(request_json,'$.params.session_input') FROM turn_admissions
            WHERE session_id=? AND generation=? AND turn_id=? AND json_type(request_json,'$.params.session_input')='object'
            ORDER BY first_offset").bind(&turn.session_id).bind(generation as i64).bind(&turn.turn_id)
            .fetch_all(&self.pool).await.map_err(database_error)?;
        rows.iter().map(|row| decode(row)).collect()
    }

    pub async fn accepted_session_input(
        &self,
        origin: &SessionInputOrigin,
    ) -> TalosResult<Option<AgentTurnRef>> {
        let key = encode(&ExecutionCommandKey::Input {
            message_id: &origin.history.message_id,
        })?;
        let row:Option<(String,String,Option<String>)>=sqlx::query_as("SELECT session_id,turn_id,json_extract(request_json,'$.params.session_input.fingerprint')
            FROM turn_admissions WHERE input_id=?1
            UNION ALL SELECT '', '', NULL FROM cleared_session_inputs WHERE input_id=?1 LIMIT 1").bind(key).fetch_optional(&self.pool).await.map_err(database_error)?;
        match row {
            None => Ok(None),
            Some((id, turn, Some(hash)))
                if id == origin.target_session_id && hash == origin.fingerprint =>
            {
                Ok(Some(AgentTurnRef::new(id, turn)))
            }
            _ => Err(reused()),
        }
    }
    /// The SQLite writer has been acquired. Fence clears, retirements, and a simultaneous
    /// send to a different target between the initial lookup and the admission commit.
    pub(super) async fn validate_session_send(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
        command: &AgentExecutionCommand,
        target: &str,
        generation: u64,
        key: &str,
    ) -> TalosResult<bool> {
        let (origin, input) = match command {
            AgentExecutionCommand::Run { params } => (&params.session_input, &params.input),
            AgentExecutionCommand::Input { params } => (&params.session_input, &params.input),
            _ => return Ok(false),
        };
        let Some(origin) = origin else {
            return Ok(false);
        };
        if origin.target_session_id != target
            || Self::is_swarm_private_on(&mut **tx, target).await?
            || origin.target_generation != generation
            || input.message_id != origin.history.message_id
        {
            return Err(TalosError::authorization_denied());
        }
        // Recheck all participants under the same writer that admits the input.
        let invalid: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM sessions s WHERE s.session_key IN (?, ?, ?)
             AND (s.kind <> 'standard' OR s.tree_root_session_id IS NOT NULL OR
                  EXISTS(SELECT 1 FROM child_sessions WHERE session_id=s.session_key)))",
        )
        .bind(target)
        .bind(origin.source.as_ref().map(|(turn, _)| &turn.session_id))
        .bind(origin.caller.as_ref().map(|(turn, _)| &turn.session_id))
        .fetch_one(&mut **tx)
        .await
        .map_err(database_error)?;
        if invalid {
            return Err(TalosError::authorization_denied());
        }
        if let Some((turn, generation)) = &origin.source {
            let live: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM sessions
                 WHERE session_key=? AND generation=? AND retired=0 AND binding_json IS NOT NULL
                   AND NOT EXISTS (SELECT 1 FROM swarm_private_sessions WHERE session_id=sessions.session_key))",
            )
            .bind(&turn.session_id)
            .bind(*generation as i64)
            .fetch_one(&mut **tx)
            .await
            .map_err(database_error)?;
            if !live {
                return Err(TalosError::authorization_denied());
            }
        }
        if let Some((caller, generation)) = &origin.caller {
            if Self::is_swarm_private_on(&mut **tx, &caller.session_id).await? {
                return Err(TalosError::authorization_denied());
            }
            let active = self.active_turn_on(&mut **tx, &caller.session_id).await?;
            if !matches!(active, Some((current, turn, ActiveTurnState::Running)) if current == *generation && turn == *caller)
            {
                return Err(TalosError::authorization_denied());
            }
        }
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM turn_admissions WHERE input_id=?1)
                OR EXISTS(SELECT 1 FROM cleared_session_inputs WHERE input_id=?1)",
        )
        .bind(key)
        .fetch_one(&mut **tx)
        .await
        .map_err(database_error)?;
        if exists {
            return Err(reused());
        }
        Ok(true)
    }
}

fn reused() -> TalosError {
    TalosError::new(
        ErrorCode::IdempotencyConflict,
        "This Session send key is already in use.",
    )
}
