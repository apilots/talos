//! Durable Worker-local delivery reservation, deduplication, and causal chain accounting.

mod admission;
mod approval;
pub(super) mod canonical;
mod chain;
mod content;
pub(super) mod reconciliation;
pub(super) mod scheduling;
pub(super) mod types;
mod validation;

use talos_error::{ErrorCode, TalosError, TalosResult};

pub use scheduling::WorkerPendingDeliveryHead;
use types::StoredReceiptRow;
#[cfg(test)]
use types::{StoredDeliveryRow, WorkerDeliveryRecord};
pub use types::{
    WorkerDeliveryAttribution, WorkerDeliveryAttributionRequester, WorkerDeliveryAuthor,
    WorkerDeliveryBoundary, WorkerDeliveryCausalOrigin, WorkerDeliveryContextResolution,
    WorkerDeliveryInput, WorkerDeliveryLimits, WorkerDeliveryPreparationOutcome,
    WorkerDeliveryPreparedContext, WorkerDeliveryPreparedSubmission, WorkerDeliveryReceipt,
    WorkerDeliveryReceiptStatus, WorkerDeliveryRequester, WorkerDeliveryReservationRequest,
    WorkerDeliverySubmissionOutcome, WorkerDeliveryTargetInfo,
};

use super::{database_error, encode, WorkerExecutionStore};

impl WorkerExecutionStore {
    /// Atomically reserve one durable delivery in FIFO order, deduplicating by trusted
    /// request key and enforcing target capacity, scope, forward visibility, and chain limits.
    pub async fn reserve_delivery(
        &self,
        request: &WorkerDeliveryReservationRequest,
        limits: WorkerDeliveryLimits,
    ) -> TalosResult<WorkerDeliveryReceipt> {
        self.reserve_delivery_with_policy(request, limits, None)
            .await
    }

    /// Reserve a client send and its trusted configuration in one atomic write.
    pub async fn reserve_delivery_with_policy(
        &self,
        request: &WorkerDeliveryReservationRequest,
        limits: WorkerDeliveryLimits,
        context: Option<&agent_protocol::AgentContext>,
    ) -> TalosResult<WorkerDeliveryReceipt> {
        self.reserve_delivery_authorized(request, limits, context, None)
            .await
    }

    /// Consume exact committed confirmation together with reservation, or reserve an allowed send.
    pub async fn reserve_confirmed_tool_delivery(
        &self,
        request: &WorkerDeliveryReservationRequest,
        limits: WorkerDeliveryLimits,
        token: Option<&str>,
    ) -> TalosResult<WorkerDeliveryReceipt> {
        let mut request = request.clone();
        if let Some(token) = token {
            let binding: Option<String> = sqlx::query_scalar(
                "SELECT binding_json FROM session_tool_approvals WHERE token = ? AND request_key = ?",
            )
            .bind(token)
            .bind(validation::delivery_request_key(&request.requester)?)
            .fetch_optional(&self.pool)
            .await
            .map_err(database_error)?;
            let binding: approval::ConfirmationBinding =
                serde_json::from_str(&binding.ok_or_else(TalosError::authorization_denied)?)
                    .map_err(|_| TalosError::authorization_denied())?;
            request.authorization_boundary = Some(WorkerDeliveryBoundary {
                target_generation: binding.target_generation,
                event_offset: binding.event_offset,
            });
        }
        self.reserve_delivery_authorized(&request, limits, None, token)
            .await
    }

    async fn reserve_delivery_authorized(
        &self,
        request: &WorkerDeliveryReservationRequest,
        limits: WorkerDeliveryLimits,
        context: Option<&agent_protocol::AgentContext>,
        token: Option<&str>,
    ) -> TalosResult<WorkerDeliveryReceipt> {
        validation::validate_request_shape(request)?;

        // Acquire sorted, deduplicated JSONL gates before the SQLite writer boundary.
        let _read_gates = self.confirmation_read_gates(request).await?;
        let request_key = validation::delivery_request_key(&request.requester)?;
        let request_fingerprint = validation::delivery_request_fingerprint(request)?;
        let user_id = request.requester.user_id();

        let mut tx = self.pool.begin().await.map_err(database_error)?;
        // Acquire the SQLite writer lock immediately to prevent read-to-write lock
        // upgrade failures under high concurrency.
        sqlx::query("UPDATE sessions SET generation = generation WHERE session_id = ?")
            .bind(&request.target_session_id)
            .execute(&mut *tx)
            .await
            .map_err(database_error)?;

        if let Some(receipt) =
            Self::replay_delivery_in_tx(&mut tx, request, &request_key, &request_fingerprint)
                .await?
        {
            tx.commit().await.map_err(database_error)?;
            return Ok(receipt);
        }

        let target =
            validation::validate_primary_session(&mut tx, &request.target_session_id, user_id)
                .await?;
        let authorized_after_event_seq = validation::resolve_authorization_boundary(
            &mut tx,
            &request.target_session_id,
            target.generation,
            request.authorization_boundary,
        )
        .await?;

        let caller_generation = match &request.requester {
            WorkerDeliveryRequester::Client { .. } => None,
            WorkerDeliveryRequester::Tool {
                user_id, caller, ..
            } => {
                let caller_session =
                    validation::validate_primary_session(&mut tx, &caller.session_id, user_id)
                        .await?;
                if caller_session.binding.agent_id != caller.agent_id
                    || caller_session.active_turn_id.as_deref() != Some(caller.turn_id.as_str())
                {
                    return Err(TalosError::authorization_denied());
                }
                Some(caller_session.generation)
            }
        };

        let resolved = self.resolve_delivery_content(&mut tx, request).await?;
        if let Some(token) = token {
            self.consume_tool_confirmation(&mut tx, request, token)
                .await?;
        }

        let pending_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)
             FROM session_deliveries
             WHERE target_session_id = ? AND target_generation = ? AND status = 'pending'",
        )
        .bind(&request.target_session_id)
        .bind(target.generation as i64)
        .fetch_one(&mut *tx)
        .await
        .map_err(database_error)?;
        if pending_count >= i64::from(limits.max_pending_per_target.get()) {
            return Err(TalosError::new(
                ErrorCode::MessageQueueFull,
                "Target Session pending delivery capacity reached.",
            ));
        }

        let delivery_id = new_distinct_delivery_id(&resolved.message_id);
        let chain = chain::reserve_chain_hop(
            &mut tx,
            request,
            &delivery_id,
            caller_generation,
            limits.max_automatic_hops,
            token,
        )
        .await?;

        let (
            requester_kind,
            client_request_id,
            caller_session_id,
            caller_turn_id,
            caller_agent_id,
            caller_call_id,
        ) = match &request.requester {
            WorkerDeliveryRequester::Client {
                client_request_id, ..
            } => (
                "client",
                Some(client_request_id.as_str()),
                None,
                None,
                None,
                None,
            ),
            WorkerDeliveryRequester::Tool {
                caller, call_id, ..
            } => (
                "tool",
                None,
                Some(caller.session_id.as_str()),
                Some(caller.turn_id.as_str()),
                Some(caller.agent_id.as_str()),
                Some(call_id.as_str()),
            ),
        };
        let author_json = encode(&types::StoredDeliveryAuthor {
            author: resolved.author.clone(),
            author_source: resolved.author_source,
        })?;
        let created_at = chrono::Utc::now().timestamp();

        let fifo_seq: i64 = sqlx::query_scalar(
            "INSERT INTO session_deliveries (
                delivery_id, request_key, request_fingerprint, requester_kind, user_id,
                client_request_id, caller_session_id, caller_turn_id, caller_agent_id,
                caller_call_id, caller_generation, target_session_id, target_generation,
                authorized_after_event_seq, chain_root_delivery_id, parent_delivery_id,
                input_kind, message_id, author_json, message_text,
                forward_source_session_id, forward_source_turn_id, forward_source_generation,
                status, created_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'pending', ?)
            RETURNING fifo_seq",
        )
        .bind(&delivery_id)
        .bind(&request_key)
        .bind(&request_fingerprint)
        .bind(requester_kind)
        .bind(user_id)
        .bind(client_request_id)
        .bind(caller_session_id)
        .bind(caller_turn_id)
        .bind(caller_agent_id)
        .bind(caller_call_id)
        .bind(caller_generation.map(|value| value as i64))
        .bind(&request.target_session_id)
        .bind(target.generation as i64)
        .bind(authorized_after_event_seq)
        .bind(&chain.chain_root_delivery_id)
        .bind(&chain.parent_delivery_id)
        .bind(resolved.input_kind)
        .bind(&resolved.message_id)
        .bind(&author_json)
        .bind(&resolved.text)
        .bind(&resolved.forward_source_session_id)
        .bind(&resolved.forward_source_turn_id)
        .bind(resolved.forward_source_generation.map(|value| value as i64))
        .bind(created_at)
        .fetch_one(&mut *tx)
        .await
        .map_err(database_error)?;

        if let Some(context) = context {
            if !matches!(request.requester, WorkerDeliveryRequester::Client { .. })
                || context.session.session_id != request.target_session_id
                || context.session.workspace.user_id != user_id
            {
                return Err(TalosError::authorization_denied());
            }
            Self::write_delivery_policy(&mut tx, context).await?;
        }
        if let Some(token) = token {
            sqlx::query(
                "UPDATE session_tool_approvals SET consumed_delivery_id = ? WHERE token = ?",
            )
            .bind(&delivery_id)
            .bind(token)
            .execute(&mut *tx)
            .await
            .map_err(database_error)?;
        }
        tx.commit().await.map_err(database_error)?;

        Ok(WorkerDeliveryReceipt {
            delivery_id,
            message_id: resolved.message_id,
            target_session_id: request.target_session_id.clone(),
            fifo_seq,
            status: WorkerDeliveryReceiptStatus::Pending,
            author: resolved.author,
            chain_root_delivery_id: chain.chain_root_delivery_id,
            parent_delivery_id: chain.parent_delivery_id,
            caller_generation,
            target_generation: target.generation,
            forward_source_generation: resolved.forward_source_generation,
            authorized_after_event_seq,
        })
    }

    /// Replay an authorized existing request without publishing settings or requiring admission gates.
    pub async fn replay_delivery(
        &self,
        request: &WorkerDeliveryReservationRequest,
    ) -> TalosResult<Option<WorkerDeliveryReceipt>> {
        validation::validate_request_shape(request)?;
        let request_key = validation::delivery_request_key(&request.requester)?;
        let request_fingerprint = validation::delivery_request_fingerprint(request)?;
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        Self::replay_delivery_in_tx(&mut tx, request, &request_key, &request_fingerprint).await
    }

    async fn replay_delivery_in_tx(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        request: &WorkerDeliveryReservationRequest,
        request_key: &str,
        request_fingerprint: &str,
    ) -> TalosResult<Option<WorkerDeliveryReceipt>> {
        let existing: Option<StoredReceiptRow> = sqlx::query_as(
            "SELECT fifo_seq, delivery_id, request_fingerprint, caller_generation,
                    target_session_id, target_generation, authorized_after_event_seq,
                    chain_root_delivery_id, parent_delivery_id, message_id, author_json,
                    forward_source_generation, status, admitted_turn_id, rejected_reason
             FROM session_deliveries
             WHERE request_key = ?",
        )
        .bind(request_key)
        .fetch_optional(&mut **tx)
        .await
        .map_err(database_error)?;

        if let Some(existing) = existing {
            if existing.request_fingerprint != request_fingerprint {
                return Err(TalosError::new(
                    ErrorCode::IdempotencyConflict,
                    "Delivery request key was already reserved with different parameters.",
                ));
            }
            validation::revalidate_replay_scope(tx, request, &existing).await?;
            return existing.into_receipt().map(Some);
        }
        Ok(None)
    }

    /// Look up one delivery receipt owned by `user_id` without exposing message text.
    pub async fn delivery_receipt(
        &self,
        delivery_id: &str,
        user_id: &str,
    ) -> TalosResult<Option<WorkerDeliveryReceipt>> {
        if user_id.trim().is_empty() {
            return Err(TalosError::authorization_denied());
        }
        if delivery_id.trim().is_empty() {
            return Ok(None);
        }
        let row: Option<StoredReceiptRow> = sqlx::query_as(
            "SELECT fifo_seq, delivery_id, request_fingerprint, caller_generation,
                    target_session_id, target_generation, authorized_after_event_seq,
                    chain_root_delivery_id, parent_delivery_id, message_id, author_json,
                    forward_source_generation, status, admitted_turn_id, rejected_reason
             FROM session_deliveries
             WHERE delivery_id = ? AND user_id = ?",
        )
        .bind(delivery_id)
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?;
        row.map(StoredReceiptRow::into_receipt).transpose()
    }

    /// List pending deliveries for an active `target_session_id` owned by `user_id` in FIFO order.
    pub async fn pending_deliveries_for_target(
        &self,
        target_session_id: &str,
        user_id: &str,
    ) -> TalosResult<Vec<WorkerDeliveryReceipt>> {
        if user_id.trim().is_empty() {
            return Err(TalosError::authorization_denied());
        }
        if target_session_id.trim().is_empty() {
            return Ok(Vec::new());
        }
        let rows: Vec<StoredReceiptRow> = sqlx::query_as(
            "SELECT d.fifo_seq, d.delivery_id, d.request_fingerprint, d.caller_generation,
                    d.target_session_id, d.target_generation, d.authorized_after_event_seq,
                    d.chain_root_delivery_id, d.parent_delivery_id, d.message_id, d.author_json,
                    d.forward_source_generation, d.status, d.admitted_turn_id, d.rejected_reason
             FROM session_deliveries d
             JOIN sessions s ON s.session_id = d.target_session_id
             WHERE d.target_session_id = ?
               AND d.user_id = ?
               AND d.status = 'pending'
               AND s.retired = 0
               AND d.target_generation = s.generation
             ORDER BY d.fifo_seq ASC",
        )
        .bind(target_session_id)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(database_error)?;
        rows.into_iter()
            .map(StoredReceiptRow::into_receipt)
            .collect()
    }

    /// Read authorized attribution metadata for one delivery owned by `user_id`.
    /// Never exposes private text, fingerprints, or cross-account records.
    pub async fn delivery_attribution(
        &self,
        delivery_id: &str,
        user_id: &str,
    ) -> TalosResult<Option<WorkerDeliveryAttribution>> {
        if user_id.trim().is_empty() {
            return Err(TalosError::authorization_denied());
        }
        if delivery_id.trim().is_empty() {
            return Ok(None);
        }
        #[derive(sqlx::FromRow)]
        struct AttributionRow {
            delivery_id: String,
            target_session_id: String,
            target_generation: i64,
            admitted_turn_id: Option<String>,
            requester_kind: String,
            user_id: String,
            caller_agent_id: Option<String>,
            message_id: String,
            author_json: String,
            forward_source_session_id: Option<String>,
            forward_source_turn_id: Option<String>,
            forward_source_generation: Option<i64>,
        }
        let row: Option<AttributionRow> = sqlx::query_as(
            "SELECT delivery_id, target_session_id, target_generation, admitted_turn_id,
                    requester_kind, user_id, caller_agent_id, message_id,
                    author_json, forward_source_session_id, forward_source_turn_id,
                    forward_source_generation
             FROM session_deliveries
             WHERE delivery_id = ? AND user_id = ?",
        )
        .bind(delivery_id)
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let requester = match row.requester_kind.as_str() {
            "client" => WorkerDeliveryAttributionRequester::User {
                user_id: row.user_id,
            },
            "tool" => WorkerDeliveryAttributionRequester::Agent {
                agent_id: row.caller_agent_id.ok_or_else(|| {
                    TalosError::internal("Tool delivery attribution is missing caller_agent_id.")
                })?,
            },
            _ => {
                return Err(TalosError::internal(
                    "Worker delivery attribution has an unknown requester kind.",
                ));
            }
        };
        let stored_author: types::StoredDeliveryAuthor = super::decode(&row.author_json)?;
        let author_source = stored_author.source(
            row.forward_source_session_id.as_deref(),
            row.forward_source_turn_id.as_deref(),
            row.forward_source_generation,
        )?;
        let author = stored_author.author;
        let forward_source_turn = match (
            row.forward_source_session_id.as_deref(),
            row.forward_source_turn_id.as_deref(),
        ) {
            (Some(session_id), Some(turn_id)) => {
                Some(talos_agent_api::AgentTurnRef::new(session_id, turn_id))
            }
            (None, None) => None,
            _ => {
                return Err(TalosError::internal(
                    "Worker delivery attribution has an incomplete forward source.",
                ));
            }
        };
        let forward_source_generation = row
            .forward_source_generation
            .map(|value| {
                u64::try_from(value).map_err(|_| {
                    TalosError::internal(
                        "Worker delivery forward source generation cannot be negative.",
                    )
                })
            })
            .transpose()?;
        Ok(Some(WorkerDeliveryAttribution {
            author_source_turn: author_source.as_ref().map(|source| source.turn.clone()),
            author_source_generation: author_source.map(|source| source.generation),
            delivery_id: row.delivery_id,
            target_session_id: row.target_session_id,
            target_generation: u64::try_from(row.target_generation).map_err(|_| {
                TalosError::internal("Worker delivery target generation cannot be negative.")
            })?,
            admitted_turn_id: row.admitted_turn_id,
            requester,
            message_id: row.message_id,
            author,
            forward_source_turn,
            forward_source_generation,
        }))
    }

    #[cfg(test)]
    pub(crate) async fn delivery_record(
        &self,
        delivery_id: &str,
        user_id: &str,
    ) -> TalosResult<Option<WorkerDeliveryRecord>> {
        if user_id.trim().is_empty() {
            return Err(TalosError::authorization_denied());
        }
        if delivery_id.trim().is_empty() {
            return Ok(None);
        }
        let row: Option<StoredDeliveryRow> = sqlx::query_as(
            "SELECT d.fifo_seq, d.delivery_id, d.request_fingerprint, d.caller_generation,
                    d.target_session_id, d.target_generation, d.authorized_after_event_seq,
                    d.chain_root_delivery_id, d.parent_delivery_id, d.message_id, d.author_json,
                    d.message_text, d.forward_source_session_id, d.forward_source_turn_id,
                    d.forward_source_generation, d.status, d.admitted_turn_id, d.rejected_reason,
                    d.created_at, c.hop_count
             FROM session_deliveries d
             JOIN delivery_chains c ON c.chain_root_delivery_id = d.chain_root_delivery_id
             WHERE d.delivery_id = ? AND d.user_id = ?",
        )
        .bind(delivery_id)
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let forward_source_turn = match (
            row.forward_source_session_id.as_deref(),
            row.forward_source_turn_id.as_deref(),
        ) {
            (Some(session_id), Some(turn_id)) => {
                Some(talos_agent_api::AgentTurnRef::new(session_id, turn_id))
            }
            _ => None,
        };
        let chain_hop_count = u32::try_from(row.hop_count).map_err(|_| {
            TalosError::internal("Worker delivery chain hop count is out of bounds.")
        })?;
        let text = row.message_text;
        let created_at = row.created_at;
        let receipt = StoredReceiptRow {
            fifo_seq: row.fifo_seq,
            delivery_id: row.delivery_id,
            request_fingerprint: row.request_fingerprint,
            caller_generation: row.caller_generation,
            target_session_id: row.target_session_id,
            target_generation: row.target_generation,
            authorized_after_event_seq: row.authorized_after_event_seq,
            chain_root_delivery_id: row.chain_root_delivery_id,
            parent_delivery_id: row.parent_delivery_id,
            message_id: row.message_id,
            author_json: row.author_json,
            forward_source_generation: row.forward_source_generation,
            status: row.status,
            admitted_turn_id: row.admitted_turn_id,
            rejected_reason: row.rejected_reason,
        }
        .into_receipt()?;
        Ok(Some(WorkerDeliveryRecord {
            receipt,
            text,
            forward_source_turn,
            chain_hop_count,
            created_at,
        }))
    }
}

fn new_distinct_delivery_id(message_id: &str) -> String {
    let mut delivery_id = uuid::Uuid::new_v4().to_string();
    while delivery_id == message_id {
        delivery_id = uuid::Uuid::new_v4().to_string();
    }
    delivery_id
}

#[cfg(test)]
#[path = "delivery_tests.rs"]
mod tests;
