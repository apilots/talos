//! Bounded FIFO delivery head scanning and per-generation pending delivery checks.

use sqlx::{Sqlite, Transaction};
use talos_error::{TalosError, TalosResult};

use crate::execution::{database_error, WorkerExecutionStore};

/// Head pending delivery for one target Session returned by bounded drain scans.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerPendingDeliveryHead {
    pub delivery_id: String,
    pub user_id: String,
    pub target_session_id: String,
    pub target_generation: u64,
    pub fifo_seq: i64,
    pub submission_state: String,
}

/// Filter out irrecoverably uncertain old-generation deliveries after a Session clear:
/// an old-generation `submitting_uncertain` row with no committed `turn_admissions` record must
/// remain `pending` forever (never guess absence), so it must not starve fresh-generation
/// deliveries. Stale `reserved`/`prepared` rows are NOT excluded so they settle `rejected`, and
/// committed-before-clear `submitting_uncertain` rows are NOT excluded so they reconcile `admitted`.
const SCANNABLE_PENDING_FILTER: &str = "
    NOT (
        d.submission_state = 'submitting_uncertain'
        AND s.generation IS NOT NULL
        AND d.target_generation != s.generation
        AND NOT EXISTS (
            SELECT 1 FROM turn_admissions ta
            WHERE ta.session_id = d.target_session_id
              AND ta.generation = d.target_generation
              AND (
                  ta.turn_id = d.prepared_turn_id
                  OR json_extract(ta.request_json, '$.params.delivery_input') = d.delivery_id
              )
        )
    )
";

impl WorkerExecutionStore {
    /// Observe whether the target Session's current generation has any pending durable delivery.
    pub async fn has_pending_delivery_for_session(&self, session_id: &str) -> TalosResult<bool> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let row: Option<(i64, i64)> =
            sqlx::query_as("SELECT generation, retired FROM sessions WHERE session_id = ?")
                .bind(session_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(database_error)?;
        let Some((generation, retired)) = row else {
            tx.commit().await.map_err(database_error)?;
            return Ok(false);
        };
        if retired != 0 {
            tx.commit().await.map_err(database_error)?;
            return Ok(false);
        }
        let generation = u64::try_from(generation).map_err(|_| {
            TalosError::internal("Worker execution Session generation is negative.")
        })?;
        let pending = has_pending_delivery_in_tx(&mut tx, session_id, generation).await?;
        tx.commit().await.map_err(database_error)?;
        Ok(pending)
    }

    /// Bounded cursor-based scan returning the scannable FIFO head pending delivery for up to
    /// `limit` distinct target Sessions sorted by `target_session_id ASC` after `after_session_id`.
    pub async fn list_pending_delivery_heads(
        &self,
        limit: usize,
        after_session_id: Option<&str>,
    ) -> TalosResult<Vec<WorkerPendingDeliveryHead>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let limit_i64 = i64::try_from(limit).unwrap_or(i64::MAX);
        let query = format!(
            "SELECT head.delivery_id, head.user_id, head.target_session_id, head.target_generation,
                    head.fifo_seq, head.submission_state
             FROM session_deliveries head
             WHERE head.status = 'pending'
               AND head.fifo_seq = (
                   SELECT MIN(d.fifo_seq)
                   FROM session_deliveries d
                   LEFT JOIN sessions s ON s.session_id = d.target_session_id
                   WHERE d.target_session_id = head.target_session_id
                     AND d.status = 'pending'
                     AND {SCANNABLE_PENDING_FILTER}
               )
               AND (? IS NULL OR head.target_session_id > ?)
             ORDER BY head.target_session_id ASC
             LIMIT ?"
        );
        let rows: Vec<(String, String, String, i64, i64, String)> = sqlx::query_as(&query)
            .bind(after_session_id)
            .bind(after_session_id)
            .bind(limit_i64)
            .fetch_all(&self.pool)
            .await
            .map_err(database_error)?;

        rows.into_iter().map(decode_pending_head).collect()
    }

    /// Inspect one Session's current scannable FIFO head pending delivery (if any).
    pub async fn pending_delivery_head_for_session(
        &self,
        session_id: &str,
    ) -> TalosResult<Option<WorkerPendingDeliveryHead>> {
        let query = format!(
            "SELECT d.delivery_id, d.user_id, d.target_session_id, d.target_generation,
                    d.fifo_seq, d.submission_state
             FROM session_deliveries d
             LEFT JOIN sessions s ON s.session_id = d.target_session_id
             WHERE d.target_session_id = ?
               AND d.status = 'pending'
               AND {SCANNABLE_PENDING_FILTER}
             ORDER BY d.fifo_seq ASC
             LIMIT 1"
        );
        let row: Option<(String, String, String, i64, i64, String)> = sqlx::query_as(&query)
            .bind(session_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(database_error)?;

        row.map(decode_pending_head).transpose()
    }
}

/// Returns `true` when `(session_id, generation)` has at least one pending durable delivery.
pub(in crate::execution) async fn has_pending_delivery_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    session_id: &str,
    generation: u64,
) -> TalosResult<bool> {
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1 FROM session_deliveries
            WHERE target_session_id = ?
              AND target_generation = ?
              AND status = 'pending'
        )",
    )
    .bind(session_id)
    .bind(generation as i64)
    .fetch_one(&mut **tx)
    .await
    .map_err(database_error)?;
    Ok(exists)
}

/// Returns `true` when `delivery_id` is the FIFO head among pending deliveries for
/// `(session_id, generation)`.
pub(in crate::execution) async fn is_fifo_head_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    session_id: &str,
    generation: u64,
    delivery_id: &str,
) -> TalosResult<bool> {
    let head: Option<String> = sqlx::query_scalar(
        "SELECT delivery_id
         FROM session_deliveries
         WHERE target_session_id = ?
           AND target_generation = ?
           AND status = 'pending'
         ORDER BY fifo_seq ASC
         LIMIT 1",
    )
    .bind(session_id)
    .bind(generation as i64)
    .fetch_optional(&mut **tx)
    .await
    .map_err(database_error)?;
    Ok(head.as_deref() == Some(delivery_id))
}

fn decode_pending_head(
    (delivery_id, user_id, target_session_id, target_generation, fifo_seq, submission_state): (
        String,
        String,
        String,
        i64,
        i64,
        String,
    ),
) -> TalosResult<WorkerPendingDeliveryHead> {
    Ok(WorkerPendingDeliveryHead {
        delivery_id,
        user_id,
        target_session_id,
        target_generation: u64::try_from(target_generation)
            .map_err(|_| TalosError::internal("Worker delivery generation is negative."))?,
        fifo_seq,
        submission_state,
    })
}
