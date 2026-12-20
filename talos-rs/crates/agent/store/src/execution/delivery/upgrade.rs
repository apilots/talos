//! Validate legacy queue evidence before the migration removes terminal rows.
use sqlx::{Sqlite, Transaction};
use talos_error::TalosResult;

use super::reconciliation::{find_committed_admission_in_tx, load_admission_row};
use crate::execution::{conflict, database_error, WorkerExecutionStore};

#[derive(sqlx::FromRow)]
struct LegacyRequest {
    fifo_seq: i64,
    delivery_id: String,
    request_key: String,
    user_id: String,
    client_request_id: Option<String>,
    caller_session_id: Option<String>,
    caller_turn_id: Option<String>,
    caller_call_id: Option<String>,
    admitted_turn_id: Option<String>,
    generation: i64,
    target_generation: i64,
}

impl LegacyRequest {
    fn verified_digest(&self) -> TalosResult<String> {
        use super::types::DeliveryDedupKey;
        let key = match self.client_request_id.as_deref() {
            Some(client_request_id) => DeliveryDedupKey::Client {
                user_id: &self.user_id,
                client_request_id,
            },
            None => DeliveryDedupKey::Tool {
                user_id: &self.user_id,
                caller_session_id: self.caller_session_id.as_deref().ok_or_else(conflict)?,
                caller_turn_id: self.caller_turn_id.as_deref().ok_or_else(conflict)?,
                call_id: self.caller_call_id.as_deref().ok_or_else(conflict)?,
            },
        };
        if crate::execution::encode(&key)? != self.request_key
            || self.generation < self.target_generation
        {
            return Err(conflict());
        }
        Ok(super::validation::digest(&self.request_key))
    }
}

impl WorkerExecutionStore {
    pub(in crate::execution) async fn verify_legacy_deliveries(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
        version: i64,
    ) -> TalosResult<()> {
        sqlx::query("CREATE TEMP TABLE verified_delivery_keys(fifo_seq INTEGER PRIMARY KEY, digest TEXT NOT NULL)")
            .execute(&mut **tx).await.map_err(database_error)?;
        let inconsistent: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM turn_admissions a
                WHERE json_extract(a.request_json, '$.params.delivery_input') IS NOT NULL
                  AND a.input_id NOT LIKE 'fork-history:%'
                  AND NOT EXISTS (SELECT 1 FROM session_deliveries d
                      WHERE d.delivery_id = json_extract(a.request_json, '$.params.delivery_input')
                        AND d.target_session_id = a.session_id AND d.target_generation = a.generation
                        AND d.admitted_turn_id = a.turn_id AND d.status = 'admitted')
            ) OR EXISTS (
                SELECT 1 FROM session_deliveries d LEFT JOIN session_deliveries p ON p.delivery_id = d.parent_delivery_id
                WHERE d.parent_delivery_id IS NOT NULL AND (p.delivery_id IS NULL OR p.status != 'admitted'
                    OR p.chain_root_delivery_id != d.chain_root_delivery_id OR p.user_id != d.user_id
                    OR p.target_session_id != d.caller_session_id OR p.target_generation != d.caller_generation
                    OR p.admitted_turn_id != d.caller_turn_id)
            )",
        ).fetch_one(&mut **tx).await.map_err(database_error)?;
        if inconsistent {
            return Err(conflict());
        }
        let keys: Vec<LegacyRequest> = sqlx::query_as(
            "SELECT d.fifo_seq, d.delivery_id, d.request_key, d.user_id, d.client_request_id,
                    d.caller_session_id, d.caller_turn_id, d.caller_call_id, d.admitted_turn_id,
                    s.generation, d.target_generation
             FROM session_deliveries d JOIN sessions s ON s.session_id = d.target_session_id",
        )
        .fetch_all(&mut **tx)
        .await
        .map_err(database_error)?;
        for key in keys {
            let digest = key.verified_digest()?;
            // Version 9 predates the prepared command columns and submission path.
            if version >= 14 {
                let row = load_admission_row(tx, &key.delivery_id).await?;
                let prepared = row.prepared_submission()?;
                if matches!(
                    row.submission_state.as_str(),
                    "prepared" | "submitting_uncertain"
                ) && prepared.as_ref().is_none_or(|p| {
                    p.input_id != row.delivery_id
                        || p.command.idempotency_key.is_empty()
                        || p.command.request_id.is_empty()
                        || p.turn_id.is_empty()
                }) {
                    return Err(conflict());
                }
                if key.admitted_turn_id.is_some()
                    && key.generation == key.target_generation
                    && find_committed_admission_in_tx(self, tx, &row).await? != key.admitted_turn_id
                {
                    return Err(conflict());
                }
            } else if key.admitted_turn_id.is_some() {
                return Err(conflict());
            }
            sqlx::query("INSERT INTO verified_delivery_keys VALUES (?, ?)")
                .bind(key.fifo_seq)
                .bind(digest)
                .execute(&mut **tx)
                .await
                .map_err(database_error)?;
        }
        Ok(())
    }
}
