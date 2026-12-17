use agent_protocol::AgentSessionContext;
use sqlx::{Sqlite, Transaction};
use talos_agent_api::{
    AgentEvent, AgentEventPayload, AgentMessage, AgentMessageBlockContent, AgentMessageRole,
    AgentTurnRef,
};
use talos_error::{ErrorCode, TalosError, TalosResult};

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
            &mut tx,
            session,
            generation,
            &params.context.turn_id,
            delivery_id,
            &params.input,
        )
        .await?;
        tx.commit().await.map_err(database_error)
    }
}

pub(super) async fn validate_run_delivery_admission(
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
        validate_delivery_reservation(tx, session, generation, turn_id, delivery_id, &params.input)
            .await?;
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
        ) {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Session delivery admission initial MessageStarted does not match delivery_id.",
            ));
        }
        for pair in middle[1..].as_chunks::<2>().0 {
            if !matches!(
                (&pair[0].payload, &pair[1].payload),
                (
                    AgentEventPayload::MessageBlockStarted(started),
                    AgentEventPayload::MessageBlockCompleted(completed),
                ) if started.message_id == delivery_id && completed.message_id == delivery_id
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
    tx: &mut Transaction<'_, Sqlite>,
    session: &AgentSessionContext,
    generation: u64,
    turn_id: &str,
    delivery_id: &str,
    input: &AgentMessage,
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

    let reservation: Option<(String, String, i64, String, String)> = sqlx::query_as(
        "SELECT user_id, target_session_id, target_generation, status, message_text
         FROM session_deliveries
         WHERE delivery_id = ?",
    )
    .bind(delivery_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(database_error)?;
    let (owner_user_id, target_session_id, target_generation, status, authorized_text) =
        reservation.ok_or_else(|| {
            TalosError::new(
                ErrorCode::InvalidRequest,
                "Session delivery reservation does not exist.",
            )
        })?;
    if owner_user_id != session.workspace.user_id || target_session_id != session.session_id {
        return Err(TalosError::authorization_denied());
    }
    if target_generation != generation as i64 || status != "pending" {
        return Err(conflict());
    }
    if input.message_id != delivery_id || input.turn_id != turn_id {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Session delivery input identity does not match the reserved delivery.",
        ));
    }
    let [block] = input.blocks.as_slice() else {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Session delivery input must contain one authorized text block.",
        ));
    };
    let AgentMessageBlockContent::UserContent(talos_types::AgentUserContent::Text { text }) =
        &block.content
    else {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Session delivery input must contain only authorized text.",
        ));
    };
    if *text != authorized_text {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Session delivery input text does not match the reserved delivery.",
        ));
    }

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
    Ok(())
}
