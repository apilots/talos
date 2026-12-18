//! Worker-local delivery preparation, rechecks, cancellation validation, and safe rejection.

use agent_protocol::AgentCommandIdentity;
use talos_error::{ErrorCode, TalosResult};
use talos_types::IdempotentCommand;

use super::canonical::{
    has_cancellation_after_in_tx, verify_caller_scope_in_tx, verify_forward_source_in_tx,
};
use super::reconciliation::{
    load_or_reconcile_committed_in_tx, mark_rejected_in_tx, ReconciledDeliveryRow,
};
use super::scheduling::is_automatic_admission_blocked_in_tx;
use super::types::{
    WorkerDeliveryContextResolution, WorkerDeliveryPreparationOutcome,
    WorkerDeliveryPreparedSubmission,
};
use super::validation::validate_primary_session;
use crate::execution::{database_error, encode, WorkerExecutionStore};

impl WorkerExecutionStore {
    /// Under local Session ownership, reconcile committed evidence, recheck scope/policy/
    /// generations/cancellations, reject definitively on proven non-admission, defer when
    /// busy or uncertain, or persist stable prepared IDs and mark `submitting_uncertain`.
    pub async fn prepare_delivery_admission(
        &self,
        delivery_id: &str,
        user_id: &str,
        session_handoff_ready: bool,
        session_has_active_turn: bool,
        default_context: impl Into<WorkerDeliveryContextResolution>,
    ) -> TalosResult<WorkerDeliveryPreparationOutcome> {
        let info = self.delivery_target_info(delivery_id, user_id).await?;
        let forward_source_id = self.delivery_forward_source_session(delivery_id).await?;
        let _gates = self
            .acquire_sorted_read_gates(&info.target_session_id, forward_source_id.as_deref())
            .await?;

        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let row =
            match load_or_reconcile_committed_in_tx(self, &mut tx, delivery_id, user_id).await? {
                ReconciledDeliveryRow::Settled(receipt) => {
                    tx.commit().await.map_err(database_error)?;
                    return Ok(WorkerDeliveryPreparationOutcome::Settled(*receipt));
                }
                ReconciledDeliveryRow::Pending(row) => *row,
            };

        // Preserve uncertainty whenever target state changed or an execution may still be active.
        let session_row: Option<(i64, i64, Option<String>)> = sqlx::query_as(
            "SELECT generation, retired, active_turn_id FROM sessions WHERE session_id = ?",
        )
        .bind(&row.target_session_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(database_error)?;
        if row.submission_state == "submitting_uncertain" {
            if let Some((gen_now, retired_now, active_now)) = &session_row {
                if *retired_now == 0
                    && (*gen_now != row.target_generation
                        || active_now.is_some()
                        || session_has_active_turn
                        || !session_handoff_ready)
                {
                    tx.commit().await.map_err(database_error)?;
                    return Ok(WorkerDeliveryPreparationOutcome::Pending(
                        row.into_receipt()?,
                    ));
                }
            }
        }

        // 1. Target primary session recheck.
        let target_session =
            match validate_primary_session(&mut tx, &row.target_session_id, &row.user_id).await {
                Ok(target) => target,
                Err(error) if error.is_code(ErrorCode::PermissionDenied) => {
                    let reason = match session_row {
                        None | Some((_, 1, _)) => "Target Session is no longer available.",
                        Some(_) => "Target Session scope or ownership is no longer valid.",
                    };
                    let rejected = mark_rejected_in_tx(&mut tx, &row, reason).await?;
                    tx.commit().await.map_err(database_error)?;
                    return Ok(WorkerDeliveryPreparationOutcome::Settled(rejected));
                }
                Err(error) => return Err(error),
            };

        if target_session.generation as i64 != row.target_generation {
            let rejected =
                mark_rejected_in_tx(&mut tx, &row, "Target Session history was cleared.").await?;
            tx.commit().await.map_err(database_error)?;
            return Ok(WorkerDeliveryPreparationOutcome::Settled(rejected));
        }

        // 2. Caller scope recheck (active Turn on caller may have ended).
        if !verify_caller_scope_in_tx(&mut tx, &row).await? {
            let rejected =
                mark_rejected_in_tx(&mut tx, &row, "Delivery caller scope is no longer valid.")
                    .await?;
            tx.commit().await.map_err(database_error)?;
            return Ok(WorkerDeliveryPreparationOutcome::Settled(rejected));
        }

        // 3. Forward source & scope recheck.
        if !verify_forward_source_in_tx(self, &mut tx, &row).await? {
            let rejected = mark_rejected_in_tx(
                &mut tx,
                &row,
                "Forwarded message source is no longer available.",
            )
            .await?;
            tx.commit().await.map_err(database_error)?;
            return Ok(WorkerDeliveryPreparationOutcome::Settled(rejected));
        }

        // 4. Cancellation after stored boundary check (even after later success).
        let target_gen = u64::try_from(row.target_generation).map_err(|_| {
            talos_error::TalosError::internal("Worker delivery generation is negative.")
        })?;
        if has_cancellation_after_in_tx(
            self,
            &mut tx,
            &row.target_session_id,
            target_gen,
            row.authorized_after_event_seq,
        )
        .await?
        {
            let rejected = mark_rejected_in_tx(
                &mut tx,
                &row,
                "Target Session was cancelled after delivery authorization.",
            )
            .await?;
            tx.commit().await.map_err(database_error)?;
            return Ok(WorkerDeliveryPreparationOutcome::Settled(rejected));
        }

        // 5. Policy and deferred context revalidation (must run after deterministic invalidation checks
        // and never silently ignore changed permission/environment on retry).
        let resolved_default_context = match default_context.into() {
            WorkerDeliveryContextResolution::Ready(ctx) => *ctx,
            WorkerDeliveryContextResolution::PolicyDenied(policy_reason) => {
                let rejected = mark_rejected_in_tx(&mut tx, &row, &policy_reason).await?;
                tx.commit().await.map_err(database_error)?;
                return Ok(WorkerDeliveryPreparationOutcome::Settled(rejected));
            }
            WorkerDeliveryContextResolution::DeferredError(error) => return Err(error),
        };

        let existing_prepared = row.prepared_submission()?;
        let (command_key, request_id, turn_id, input_id, context, prepared_at) =
            match existing_prepared {
                Some(existing) => {
                    if existing.context != resolved_default_context {
                        let rejected = mark_rejected_in_tx(
                            &mut tx,
                            &row,
                            "Target Session policy or environment changed after delivery preparation.",
                        )
                        .await?;
                        tx.commit().await.map_err(database_error)?;
                        return Ok(WorkerDeliveryPreparationOutcome::Settled(rejected));
                    }
                    (
                        existing.command.idempotency_key,
                        existing.command.request_id,
                        existing.turn_id,
                        existing.input_id,
                        existing.context,
                        existing.prepared_at,
                    )
                }
                None => (
                    format!("delivery:{}", row.delivery_id),
                    format!("req_{}", uuid::Uuid::new_v4().simple()),
                    format!("turn_{}", uuid::Uuid::new_v4().simple()),
                    row.delivery_id.clone(),
                    resolved_default_context,
                    chrono::Utc::now().timestamp(),
                ),
            };

        // 6. Target busy and User priority/hold/unresolved owner checks
        // (must run after deterministic invalidation checks so stale/revoked heads settle Rejected).
        if target_session.active_turn_id.is_some()
            || session_has_active_turn
            || !session_handoff_ready
            || is_automatic_admission_blocked_in_tx(&mut tx, &row.target_session_id, target_gen)
                .await?
        {
            tx.commit().await.map_err(database_error)?;
            return Ok(WorkerDeliveryPreparationOutcome::Pending(
                row.into_receipt()?,
            ));
        }

        // 7. Persist stable command, Turn, input, and context BEFORE submission (never expiring).
        let context_json = encode(&context)?;
        sqlx::query(
            "UPDATE session_deliveries
             SET prepared_command_key = ?,
                 prepared_request_id = ?,
                 prepared_turn_id = ?,
                 prepared_input_id = ?,
                 prepared_context_json = ?,
                 prepared_at = ?,
                 submission_state = 'submitting_uncertain'
             WHERE delivery_id = ? AND status = 'pending'",
        )
        .bind(&command_key)
        .bind(&request_id)
        .bind(&turn_id)
        .bind(&input_id)
        .bind(&context_json)
        .bind(prepared_at)
        .bind(&row.delivery_id)
        .execute(&mut *tx)
        .await
        .map_err(database_error)?;
        let message_text = row.message_text.clone();
        let receipt = row.into_receipt()?;
        tx.commit().await.map_err(database_error)?;

        Ok(WorkerDeliveryPreparationOutcome::Ready(Box::new(
            WorkerDeliveryPreparedSubmission {
                receipt,
                target_binding: target_session.binding,
                command: AgentCommandIdentity {
                    command: IdempotentCommand::TurnSubmission,
                    idempotency_key: command_key,
                    request_id,
                },
                turn_id,
                input_id,
                message_text,
                prepared_at,
                context,
            },
        )))
    }
}
