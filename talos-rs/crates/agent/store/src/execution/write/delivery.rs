use agent_protocol::AgentSessionContext;
use sqlx::{Sqlite, Transaction};
use talos_agent_api::{
    AgentEvent, AgentEventPayload, AgentMessageBlockStatus, AgentMessageRole, AgentMessageStatus,
    AgentTurnRef,
};
use talos_error::{ErrorCode, TalosError, TalosResult};

use super::super::delivery::canonical::{
    has_cancellation_after_in_tx, verify_caller_scope_in_tx, verify_forward_source_in_tx,
    verify_prepared_run_params,
};
use super::super::delivery::reconciliation::SELECT_ADMISSION_ROW;
use super::super::delivery::scheduling::{
    has_pending_delivery_in_tx, is_automatic_admission_blocked_in_tx, is_fifo_head_in_tx,
};
use super::super::{conflict, database_error, decode, WorkerExecutionStore};

impl WorkerExecutionStore {
    /// Preflight-validate a new delivery admission before reserving Harness execution state.
    pub async fn validate_delivery_admission(
        &self,
        session: &AgentSessionContext,
        params: &agent_protocol::AgentRunParams,
    ) -> TalosResult<()> {
        params.validate()?;
        let Some(delivery_id) = params.delivery_input.as_deref() else {
            return Ok(());
        };
        if params.context.session != *session || params.context.turn_id.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "AgentContext does not match Session.",
            ));
        }
        if params.context.tree_identity != talos_types::SessionTreeIdentity::Primary {
            return Err(TalosError::authorization_denied());
        }
        let forward_source = self.delivery_forward_source_session(delivery_id).await?;
        let _gates = self
            .acquire_sorted_read_gates(&session.session_id, forward_source.as_deref())
            .await?;

        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let row: Option<(String, i64, i64, Option<String>)> = sqlx::query_as(
            "SELECT binding_json, generation, retired, active_turn_id FROM sessions WHERE session_id = ?",
        )
        .bind(&session.session_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(database_error)?;
        let (binding, generation, retired, active) = row.ok_or_else(|| {
            TalosError::new(
                ErrorCode::InvalidRequest,
                "Session delivery reservation does not exist for target Session.",
            )
        })?;
        if decode::<AgentSessionContext>(&binding)? != *session {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Worker Session binding does not match the authorized scope.",
            ));
        }
        if retired != 0 {
            return Err(TalosError::new(
                ErrorCode::SessionNotFound,
                "Worker Session was permanently deleted.",
            ));
        }
        if active.is_some() {
            return Err(conflict());
        }
        let generation = u64::try_from(generation).map_err(|_| {
            TalosError::internal("Worker execution Session generation is negative.")
        })?;
        validate_delivery_reservation(
            self,
            &mut tx,
            session,
            generation,
            &params.context.turn_id,
            delivery_id,
            params,
        )
        .await?;
        if is_automatic_admission_blocked_in_tx(&mut tx, &session.session_id, generation).await?
            || !is_fifo_head_in_tx(&mut tx, &session.session_id, generation, delivery_id).await?
        {
            return Err(conflict());
        }
        tx.commit().await.map_err(database_error)?;
        Ok(())
    }
}

pub(super) async fn commit_delivery_admission(
    tx: &mut Transaction<'_, Sqlite>,
    session_id: &str,
    generation: u64,
    turn_id: &str,
    delivery_id: &str,
    command: Option<&agent_protocol::AgentCommandIdentity>,
) -> TalosResult<()> {
    let Some(cmd) = command else {
        return Err(conflict());
    };
    if cmd.command != talos_types::IdempotentCommand::TurnSubmission {
        return Err(conflict());
    }
    let result = sqlx::query(
        "UPDATE session_deliveries
         SET status = 'admitted',
             admitted_turn_id = ?,
             rejected_reason = NULL,
             submission_state = 'admitted'
         WHERE delivery_id = ?
           AND target_session_id = ?
           AND target_generation = ?
           AND status = 'pending'
           AND submission_state = 'submitting_uncertain'
           AND prepared_turn_id = ?
           AND prepared_command_key = ?
           AND prepared_request_id = ?
           AND prepared_input_id = ?
           AND prepared_at IS NOT NULL",
    )
    .bind(turn_id)
    .bind(delivery_id)
    .bind(session_id)
    .bind(generation as i64)
    .bind(turn_id)
    .bind(&cmd.idempotency_key)
    .bind(&cmd.request_id)
    .bind(delivery_id)
    .execute(&mut **tx)
    .await
    .map_err(database_error)?;
    if result.rows_affected() != 1 {
        return Err(conflict());
    }
    Ok(())
}

pub(super) async fn validate_run_delivery_admission(
    store: &WorkerExecutionStore,
    tx: &mut Transaction<'_, Sqlite>,
    session: &AgentSessionContext,
    generation: u64,
    active: Option<&str>,
    turn_id: &str,
    params: &agent_protocol::AgentRunParams,
) -> TalosResult<()> {
    if let Some(delivery_id) = params.delivery_input.as_deref() {
        if params.context.tree_identity != talos_types::SessionTreeIdentity::Primary {
            return Err(TalosError::authorization_denied());
        }
        if active.is_some() {
            return Err(conflict());
        }
        validate_delivery_reservation(store, tx, session, generation, turn_id, delivery_id, params)
            .await?;
        if is_automatic_admission_blocked_in_tx(tx, &session.session_id, generation).await?
            || !is_fifo_head_in_tx(tx, &session.session_id, generation, delivery_id).await?
        {
            return Err(conflict());
        }
    } else {
        let claimed_delivery: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM session_deliveries WHERE delivery_id = ?)",
        )
        .bind(&params.input.message_id)
        .fetch_one(&mut **tx)
        .await
        .map_err(database_error)?;
        if claimed_delivery {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "A delivery_id cannot be claimed without delivery_input.",
            ));
        }
        if params.automation_origin.is_some()
            && (is_automatic_admission_blocked_in_tx(tx, &session.session_id, generation).await?
                || has_pending_delivery_in_tx(tx, &session.session_id, generation).await?)
        {
            return Err(conflict());
        }
    }
    Ok(())
}

pub(super) async fn validate_input_delivery_rejection(
    tx: &mut Transaction<'_, Sqlite>,
    session_id: &str,
    generation: u64,
    message_id: &str,
) -> TalosResult<()> {
    let claimed_delivery: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM session_deliveries WHERE delivery_id = ?)
         OR EXISTS(
             SELECT 1 FROM turn_admissions
             WHERE session_id = ? AND generation = ?
               AND json_extract(request_json, '$.params.delivery_input') = ?
         )",
    )
    .bind(message_id)
    .bind(session_id)
    .bind(generation as i64)
    .bind(message_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(database_error)?;
    if claimed_delivery {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Session deliveries cannot steer an active Turn.",
        ));
    }
    Ok(())
}

pub(super) fn validate_delivery_initial_events(
    identity: &AgentTurnRef,
    params: &agent_protocol::AgentRunParams,
    events: &[AgentEvent],
) -> TalosResult<()> {
    let Some(delivery_id) = params.delivery_input.as_deref() else {
        return Ok(());
    };
    if identity.turn_id != params.context.turn_id || events.len() < 2 {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Session delivery admission requires initial TurnStarted and User MessageCompleted events.",
        ));
    }
    for (index, event) in events.iter().enumerate() {
        if event.identity != *identity || event.sequence != (index as u64) + 1 {
            return Err(conflict());
        }
    }
    if !matches!(events[0].payload, AgentEventPayload::TurnStarted(_)) {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Session delivery admission must start with TurnStarted at sequence 1.",
        ));
    }
    let Some(last) = events.last() else {
        return Err(conflict());
    };
    if !matches!(&last.payload, AgentEventPayload::MessageCompleted(msg) if msg == &params.input) {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Session delivery admission must end with its initial User MessageCompleted event.",
        ));
    }
    let middle = &events[1..events.len() - 1];
    if !middle.is_empty() {
        let expected_middle_len = 1 + params.input.blocks.len().saturating_mul(2);
        if middle.len() != expected_middle_len {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Session delivery admission may contain only the initial User message events.",
            ));
        }
        if !matches!(
            &middle[0].payload,
            AgentEventPayload::MessageStarted(start)
                if start.message.message_id == delivery_id
                    && start.message.turn_id == identity.turn_id
                    && start.message.role == AgentMessageRole::User
                    && start.message.status == AgentMessageStatus::InProgress
                    && start.message.created_at == params.input.created_at
                    && start.message.completed_at.is_none()
                    && start.message.blocks.is_empty()
        ) {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Session delivery admission initial MessageStarted does not match delivery_id.",
            ));
        }
        for (pair, expected_block) in middle[1..]
            .as_chunks::<2>()
            .0
            .iter()
            .zip(params.input.blocks.iter())
        {
            if !matches!(
                (&pair[0].payload, &pair[1].payload),
                (
                    AgentEventPayload::MessageBlockStarted(started),
                    AgentEventPayload::MessageBlockCompleted(completed),
                ) if started.message_id == delivery_id
                    && completed.message_id == delivery_id
                    && started.block.block_id == expected_block.block_id
                    && started.block.started_at == expected_block.started_at
                    && started.block.status == AgentMessageBlockStatus::Running
                    && started.block.completed_at.is_none()
                    && completed.block == *expected_block
            ) {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Session delivery admission contains unexpected non-initial message events.",
                ));
            }
        }
    }
    Ok(())
}

async fn validate_delivery_reservation(
    store: &WorkerExecutionStore,
    tx: &mut Transaction<'_, Sqlite>,
    session: &AgentSessionContext,
    generation: u64,
    turn_id: &str,
    delivery_id: &str,
    params: &agent_protocol::AgentRunParams,
) -> TalosResult<()> {
    let has_turn_history: bool = sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1 FROM agent_events
            WHERE session_id = ? AND generation = ? AND turn_id = ?
        ) OR EXISTS(
            SELECT 1 FROM turn_admissions
            WHERE session_id = ? AND generation = ? AND turn_id = ?
        )",
    )
    .bind(&session.session_id)
    .bind(generation as i64)
    .bind(turn_id)
    .bind(&session.session_id)
    .bind(generation as i64)
    .bind(turn_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(database_error)?;
    if has_turn_history {
        return Err(conflict());
    }

    let row = load_admission_row_opt(tx, delivery_id)
        .await?
        .ok_or_else(|| {
            TalosError::new(
                ErrorCode::InvalidRequest,
                "Session delivery reservation does not exist.",
            )
        })?;
    if row.user_id != session.workspace.user_id || row.target_session_id != session.session_id {
        return Err(TalosError::authorization_denied());
    }
    if row.target_generation != generation as i64
        || row.status != "pending"
        || row.submission_state != "submitting_uncertain"
    {
        return Err(conflict());
    }
    verify_prepared_run_params(params, &row, session)?;

    let already_admitted: bool = sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1 FROM turn_admissions
            WHERE session_id = ?
              AND generation = ?
              AND json_extract(request_json, '$.params.delivery_input') = ?
        )",
    )
    .bind(&session.session_id)
    .bind(generation as i64)
    .bind(delivery_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(database_error)?;
    if already_admitted {
        return Err(conflict());
    }

    if !verify_caller_scope_in_tx(tx, &row).await? {
        return Err(conflict());
    }
    if !verify_forward_source_in_tx(store, tx, &row).await? {
        return Err(conflict());
    }
    if has_cancellation_after_in_tx(
        store,
        tx,
        &session.session_id,
        generation,
        row.authorized_after_event_seq,
    )
    .await?
    {
        return Err(conflict());
    }

    Ok(())
}

async fn load_admission_row_opt(
    tx: &mut Transaction<'_, Sqlite>,
    delivery_id: &str,
) -> TalosResult<Option<super::super::delivery::types::StoredDeliveryAdmissionRow>> {
    sqlx::query_as(SELECT_ADMISSION_ROW)
        .bind(delivery_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(database_error)
}
