//! Committed-evidence reconciliation and post-submission settlement.

use agent_protocol::{AgentExecutionCommand, AgentSessionContext};
use sqlx::{Sqlite, Transaction};
use talos_agent_api::{AgentEventPayload, AgentTurnRef};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::IdempotentCommand;

use super::canonical::verify_prepared_run_params;
use super::types::{
    StoredDeliveryAdmissionRow, WorkerDeliveryReceipt, WorkerDeliveryReceiptStatus,
    WorkerDeliverySubmissionOutcome,
};
use crate::execution::{
    conflict, database_error, decode, encode, turn::RecordRange, WorkerExecutionStore,
};

pub(in crate::execution) const SELECT_ADMISSION_ROW: &str = "
    SELECT fifo_seq, delivery_id, request_fingerprint, requester_kind, user_id,
           caller_session_id, caller_agent_id, caller_generation,
           target_session_id, target_generation, authorized_after_event_seq,
           chain_root_delivery_id, parent_delivery_id, input_kind, message_id,
           author_json, message_text, forward_source_session_id, forward_source_turn_id,
           forward_source_generation,
           prepared_command_key, prepared_request_id, prepared_turn_id, prepared_input_id,
           prepared_context_json, prepared_at, submission_state
    FROM session_deliveries
    WHERE delivery_id = ?";

impl WorkerExecutionStore {
    /// Reconcile committed admission evidence in `session_deliveries` or `turn_admissions`
    /// without starting a new Turn or touching uncertain/unadmitted rows.
    pub async fn reconcile_delivery_committed(
        &self,
        delivery_id: &str,
        user_id: &str,
    ) -> TalosResult<Option<WorkerDeliveryReceipt>> {
        let info = self.delivery_target_info(delivery_id, user_id).await?;
        let _gate = self
            .session_gate(&info.target_session_id)?
            .read_owned()
            .await;
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let settled =
            match load_or_reconcile_committed_in_tx(self, &mut tx, delivery_id, user_id).await? {
                ReconciledDeliveryRow::Settled(receipt) => Some(*receipt),
                ReconciledDeliveryRow::Pending(_) => None,
            };
        tx.commit().await.map_err(database_error)?;
        Ok(settled)
    }

    /// Reconcile a delivery after Harness submission failed or lost its acknowledgement.
    pub async fn settle_delivery_submission_outcome(
        &self,
        attempt: &super::WorkerDeliveryPreparedSubmission,
        user_id: &str,
        outcome: WorkerDeliverySubmissionOutcome<'_>,
    ) -> TalosResult<WorkerDeliveryReceipt> {
        let delivery_id = &attempt.receipt.delivery_id;
        let info = self.delivery_target_info(delivery_id, user_id).await?;
        let _gate = self
            .session_gate(&info.target_session_id)?
            .read_owned()
            .await;
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let row = match load_or_reconcile_committed_in_tx(self, &mut tx, delivery_id, user_id)
            .await?
        {
            ReconciledDeliveryRow::Settled(receipt) => {
                if receipt.fifo_seq != attempt.receipt.fifo_seq
                    || !matches!(&receipt.status,WorkerDeliveryReceiptStatus::Admitted{turn} if turn.turn_id==attempt.turn_id)
                {
                    return Err(conflict());
                }
                tx.commit().await.map_err(database_error)?;
                return Ok(*receipt);
            }
            ReconciledDeliveryRow::Pending(row) => *row,
        };
        if row.fifo_seq != attempt.receipt.fifo_seq
            || row.prepared_command_key.as_ref() != Some(&attempt.command.idempotency_key)
            || row.prepared_request_id.as_ref() != Some(&attempt.command.request_id)
            || row.prepared_turn_id.as_ref() != Some(&attempt.turn_id)
        {
            return Err(conflict());
        }
        match outcome {
            WorkerDeliverySubmissionOutcome::KeepUncertain => {}
            WorkerDeliverySubmissionOutcome::RestorePrepared => {
                let active_turn: Option<String> = sqlx::query_scalar(
                    "SELECT active_turn_id FROM sessions WHERE session_id = ? AND retired = 0",
                )
                .bind(&row.target_session_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(database_error)?
                .flatten();
                // Definite pre-start contention: restore retryable `prepared` state even if
                // another Turn is active, as long as it is not this delivery's prepared Turn.
                if active_turn.as_deref() != row.prepared_turn_id.as_deref()
                    && row.submission_state == "submitting_uncertain"
                {
                    restore_prepared_in_tx(&mut tx, &row.delivery_id).await?;
                }
            }
            WorkerDeliverySubmissionOutcome::RejectPreStart { reason } => {
                let session_row: Option<(i64, i64, Option<String>)> = sqlx::query_as(
                    "SELECT generation, retired, active_turn_id FROM sessions WHERE session_id = ?",
                )
                .bind(&row.target_session_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(database_error)?;
                match session_row {
                    None | Some((_, 1, _)) | Some((_, 0, None)) => {
                        let rejected = mark_rejected_in_tx(&mut tx, &row, reason).await?;
                        tx.commit().await.map_err(database_error)?;
                        return Ok(rejected);
                    }
                    Some((_, 0, Some(active_turn))) => {
                        if Some(active_turn.as_str()) != row.prepared_turn_id.as_deref()
                            && row.submission_state == "submitting_uncertain"
                        {
                            restore_prepared_in_tx(&mut tx, &row.delivery_id).await?;
                        }
                    }
                    Some(_) => {}
                }
            }
            WorkerDeliverySubmissionOutcome::RejectIfProvenAbsent { reason } => {
                let session_row: Option<(i64, i64, Option<String>)> = sqlx::query_as(
                    "SELECT generation, retired, active_turn_id FROM sessions WHERE session_id = ?",
                )
                .bind(&row.target_session_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(database_error)?;
                let can_reject = match session_row {
                    None | Some((_, 1, _)) => true,
                    Some((gen_now, 0, None)) => {
                        // Never infer absence from clear on an uncertain submission attempt.
                        gen_now == row.target_generation
                            || row.submission_state != "submitting_uncertain"
                    }
                    Some(_) => false,
                };
                if can_reject {
                    let rejected = mark_rejected_in_tx(&mut tx, &row, reason).await?;
                    tx.commit().await.map_err(database_error)?;
                    return Ok(rejected);
                }
            }
        }
        let receipt = row.into_receipt()?;
        tx.commit().await.map_err(database_error)?;
        Ok(receipt)
    }

    #[cfg(test)]
    pub(crate) async fn delivery_prepared_ids(
        &self,
        delivery_id: &str,
    ) -> TalosResult<Option<super::types::WorkerDeliveryPreparedIds>> {
        type Row = (
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<i64>,
            String,
        );
        let row: Option<Row> = sqlx::query_as(
            "SELECT prepared_command_key, prepared_request_id, prepared_turn_id,
                    prepared_input_id, prepared_at, submission_state
             FROM session_deliveries
             WHERE delivery_id = ?",
        )
        .bind(delivery_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?;
        Ok(row.map(
            |(command_key, request_id, turn_id, input_id, prepared_at, submission_state)| {
                super::types::WorkerDeliveryPreparedIds {
                    command_key,
                    request_id,
                    turn_id,
                    input_id,
                    prepared_at,
                    submission_state,
                }
            },
        ))
    }
}

pub(super) enum ReconciledDeliveryRow {
    Settled(Box<WorkerDeliveryReceipt>),
    Pending(Box<StoredDeliveryAdmissionRow>),
}

pub(super) async fn load_or_reconcile_committed_in_tx(
    store: &WorkerExecutionStore,
    tx: &mut Transaction<'_, Sqlite>,
    delivery_id: &str,
    user_id: &str,
) -> TalosResult<ReconciledDeliveryRow> {
    acquire_delivery_writer(tx, delivery_id).await?;
    if let Some(receipt) = sqlx::query_as::<_, super::types::StoredReceiptRow>(
        "SELECT * FROM live_deliveries WHERE delivery_id = ? AND user_id = ? AND status = 'admitted'",
    ).bind(delivery_id).bind(user_id).fetch_optional(&mut **tx).await.map_err(database_error)? {
        return Ok(ReconciledDeliveryRow::Settled(Box::new(receipt.into_receipt()?)));
    }
    let row = load_admission_row(tx, delivery_id).await?;
    if row.user_id != user_id {
        return Err(TalosError::authorization_denied());
    }
    if let Some(turn_id) = find_committed_admission_in_tx(store, tx, &row).await? {
        let updated = mark_admitted_in_tx(tx, &row, &turn_id).await?;
        return Ok(ReconciledDeliveryRow::Settled(Box::new(updated)));
    }
    Ok(ReconciledDeliveryRow::Pending(Box::new(row)))
}

async fn acquire_delivery_writer(
    tx: &mut Transaction<'_, Sqlite>,
    delivery_id: &str,
) -> TalosResult<()> {
    sqlx::query("UPDATE session_deliveries SET delivery_id = delivery_id WHERE delivery_id = ?")
        .bind(delivery_id)
        .execute(&mut **tx)
        .await
        .map_err(database_error)?;
    Ok(())
}

pub(super) async fn load_admission_row(
    tx: &mut Transaction<'_, Sqlite>,
    delivery_id: &str,
) -> TalosResult<StoredDeliveryAdmissionRow> {
    sqlx::query_as(SELECT_ADMISSION_ROW)
        .bind(delivery_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(database_error)?
        .ok_or_else(|| {
            TalosError::new(
                ErrorCode::ResourceNotFound,
                "Session delivery reservation does not exist.",
            )
        })
}

pub(super) async fn find_committed_admission_in_tx(
    store: &WorkerExecutionStore,
    tx: &mut Transaction<'_, Sqlite>,
    row: &StoredDeliveryAdmissionRow,
) -> TalosResult<Option<String>> {
    let Some(prepared) = row.prepared_submission()? else {
        let unsolicited: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM turn_admissions
                WHERE session_id = ? AND generation = ?
                  AND json_extract(request_json, '$.params.delivery_input') = ?
            ) OR EXISTS(
                SELECT 1 FROM agent_events
                WHERE session_id = ? AND generation = ? AND message_id = ?
            )",
        )
        .bind(&row.target_session_id)
        .bind(row.target_generation)
        .bind(&row.delivery_id)
        .bind(&row.target_session_id)
        .bind(row.target_generation)
        .bind(&row.delivery_id)
        .fetch_one(&mut **tx)
        .await
        .map_err(database_error)?;
        return if unsolicited {
            Err(conflict())
        } else {
            Ok(None)
        };
    };

    let encoded_cmd_key = encode(&crate::execution::ExecutionCommandKey::Product {
        command: IdempotentCommand::TurnSubmission,
        key: &prepared.command.idempotency_key,
    })?;
    let rows: Vec<(String, String, String, i64, i64)> = sqlx::query_as(
        "SELECT turn_id, input_id, request_json, first_offset, last_offset
         FROM turn_admissions
         WHERE session_id = ?
           AND generation = ?
           AND (
               json_extract(request_json, '$.params.delivery_input') = ?
               OR input_id = ?
               OR turn_id = ?
           )",
    )
    .bind(&row.target_session_id)
    .bind(row.target_generation)
    .bind(&row.delivery_id)
    .bind(&encoded_cmd_key)
    .bind(&prepared.turn_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(database_error)?;

    if rows.is_empty() {
        let orphan_events: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM agent_events
                WHERE session_id = ? AND generation = ? AND (turn_id = ? OR message_id = ?)
            )",
        )
        .bind(&row.target_session_id)
        .bind(row.target_generation)
        .bind(&prepared.turn_id)
        .bind(&row.delivery_id)
        .fetch_one(&mut **tx)
        .await
        .map_err(database_error)?;
        return if orphan_events {
            Err(conflict())
        } else {
            Ok(None)
        };
    }
    if rows.len() > 1 {
        return Err(conflict());
    }
    let (turn_id, actual_input_id, request_json, first_offset, last_offset) = &rows[0];
    if *turn_id != prepared.turn_id {
        return Err(conflict());
    }
    let command: AgentExecutionCommand = decode(request_json)?;
    let expected_cmd_key = crate::execution::command_key(&command)?;
    if *actual_input_id != expected_cmd_key || *actual_input_id != encoded_cmd_key {
        return Err(conflict());
    }
    let AgentExecutionCommand::Run { params } = command else {
        return Err(conflict());
    };
    let binding_json: Option<String> =
        sqlx::query_scalar("SELECT binding_json FROM sessions WHERE session_id = ?")
            .bind(&row.target_session_id)
            .fetch_optional(&mut **tx)
            .await
            .map_err(database_error)?;
    let target_binding: AgentSessionContext = binding_json
        .as_deref()
        .map(decode)
        .transpose()?
        .ok_or_else(conflict)?;
    verify_prepared_run_params(&params, row, &target_binding).map_err(|_| conflict())?;

    let turn_started_range: Option<(i64, i64)> = sqlx::query_as(
        "SELECT body_offset, body_bytes
         FROM agent_events
         WHERE session_id = ? AND generation = ? AND turn_id = ?
           AND event_offset BETWEEN ? AND ?
           AND sequence = 1
         LIMIT 1",
    )
    .bind(&row.target_session_id)
    .bind(row.target_generation)
    .bind(turn_id)
    .bind(first_offset)
    .bind(last_offset)
    .fetch_optional(&mut **tx)
    .await
    .map_err(database_error)?;
    let Some((start_offset, start_bytes)) = turn_started_range else {
        return Err(conflict());
    };
    let target_gen = u64::try_from(row.target_generation)
        .map_err(|_| TalosError::internal("Worker delivery generation is negative."))?;
    let started_event = store
        .read_turn_event(
            &row.target_session_id,
            target_gen,
            RecordRange {
                offset: start_offset,
                bytes: start_bytes,
            },
        )
        .await?;
    if started_event.identity != AgentTurnRef::new(&row.target_session_id, turn_id)
        || !matches!(started_event.payload, AgentEventPayload::TurnStarted(_))
    {
        return Err(conflict());
    }

    let message_ranges: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT body_offset, body_bytes
         FROM agent_events
         WHERE session_id = ? AND generation = ? AND turn_id = ?
           AND event_offset BETWEEN ? AND ?
           AND event_kind = 'messageCompleted' AND message_id = ?",
    )
    .bind(&row.target_session_id)
    .bind(row.target_generation)
    .bind(turn_id)
    .bind(first_offset)
    .bind(last_offset)
    .bind(&row.delivery_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(database_error)?;
    let [(body_offset, body_bytes)] = message_ranges.as_slice() else {
        return Err(conflict());
    };
    let event = store
        .read_turn_event(
            &row.target_session_id,
            target_gen,
            RecordRange {
                offset: *body_offset,
                bytes: *body_bytes,
            },
        )
        .await?;
    if event.identity != AgentTurnRef::new(&row.target_session_id, turn_id)
        || event.payload != AgentEventPayload::MessageCompleted(params.input.clone())
    {
        return Err(conflict());
    }
    Ok(Some(turn_id.clone()))
}

pub(in crate::execution) async fn mark_admitted_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    row: &StoredDeliveryAdmissionRow,
    turn_id: &str,
) -> TalosResult<WorkerDeliveryReceipt> {
    let result = sqlx::query(
        "UPDATE turn_admissions SET
         (delivery_id, delivery_key, delivery_fingerprint, delivery_chain_root, delivery_metadata) =
            (SELECT delivery_id, request_key, request_fingerprint, chain_root_delivery_id, metadata
             FROM delivery_metadata_source WHERE fifo_seq = ?)
         WHERE session_id = ? AND generation = ? AND turn_id = ?
           AND json_extract(request_json, '$.params.delivery_input') = ? AND delivery_id IS NULL",
    )
    .bind(row.fifo_seq)
    .bind(&row.target_session_id)
    .bind(row.target_generation)
    .bind(turn_id)
    .bind(&row.delivery_id)
    .execute(&mut **tx)
    .await
    .map_err(database_error)?;
    if result.rows_affected() != 1 {
        return Err(conflict());
    }
    delete_reservation(tx, row).await?;
    let mut receipt = row.to_receipt()?;
    receipt.status = WorkerDeliveryReceiptStatus::Admitted {
        turn: AgentTurnRef::new(&row.target_session_id, turn_id),
    };
    Ok(receipt)
}

async fn restore_prepared_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    delivery_id: &str,
) -> TalosResult<()> {
    sqlx::query(
        "UPDATE session_deliveries
         SET submission_state = 'prepared'
         WHERE delivery_id = ?",
    )
    .bind(delivery_id)
    .execute(&mut **tx)
    .await
    .map_err(database_error)?;
    Ok(())
}

pub(super) async fn mark_rejected_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    row: &StoredDeliveryAdmissionRow,
    reason: &str,
) -> TalosResult<WorkerDeliveryReceipt> {
    delete_reservation(tx, row).await?;
    // A client root has no descendants before admission. Automatic Turn roots
    // keep their shared hop charge even when one sibling is rejected.
    sqlx::query("DELETE FROM delivery_chains AS c WHERE chain_root_delivery_id = ? AND turn_root_key IS NULL
        AND NOT EXISTS (SELECT 1 FROM live_deliveries WHERE chain_root_delivery_id = c.chain_root_delivery_id)")
        .bind(&row.chain_root_delivery_id).execute(&mut **tx).await.map_err(database_error)?;
    let mut receipt = row.to_receipt()?;
    receipt.status = WorkerDeliveryReceiptStatus::Rejected {
        reason: reason.to_owned(),
    };
    Ok(receipt)
}

async fn delete_reservation(
    tx: &mut Transaction<'_, Sqlite>,
    row: &StoredDeliveryAdmissionRow,
) -> TalosResult<()> {
    let result = sqlx::query("DELETE FROM session_deliveries WHERE fifo_seq = ? AND delivery_id = ? AND prepared_command_key IS ?")
        .bind(row.fifo_seq).bind(&row.delivery_id).bind(&row.prepared_command_key)
        .execute(&mut **tx).await.map_err(database_error)?;
    if result.rows_affected() != 1 {
        return Err(conflict());
    }
    Ok(())
}
