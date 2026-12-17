//! Public and internal types for Worker-local delivery reservation.

use agent_protocol::AgentSessionContext;
use talos_agent_api::AgentTurnRef;
use talos_error::{TalosError, TalosResult};
use talos_types::AgentCaller;

use crate::execution::decode;

pub use talos_types::SessionDeliveryConfig as WorkerDeliveryLimits;

/// Trusted causal origin of a Worker-local Tool delivery request.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum WorkerDeliveryCausalOrigin {
    /// Turn started directly by a user or fresh approval (no parent delivery).
    /// Sibling Tool sends within this Turn share one Turn-rooted chain budget.
    FreshTurn,
    /// Turn triggered by an existing delivery; inherits its chain root and checks cycles.
    FollowUp { parent_delivery_id: String },
}

/// Trusted caller identity for a Worker-local delivery reservation.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum WorkerDeliveryRequester {
    Client {
        user_id: String,
        client_request_id: String,
    },
    Tool {
        user_id: String,
        caller: AgentCaller,
        call_id: String,
        causal_origin: WorkerDeliveryCausalOrigin,
    },
}

impl WorkerDeliveryRequester {
    pub(super) fn user_id(&self) -> &str {
        match self {
            Self::Client { user_id, .. } | Self::Tool { user_id, .. } => user_id,
        }
    }
}

/// Delivery payload: plain text or immutable reference to a completed visible message.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum WorkerDeliveryInput {
    Text {
        text: String,
    },
    Forward {
        source_turn: AgentTurnRef,
        message_id: String,
    },
}

/// Boundary captured by the trusted owner before deferred reservation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct WorkerDeliveryBoundary {
    pub target_generation: u64,
    pub event_offset: i64,
}

/// Trusted internal reservation request accepted by `WorkerExecutionStore`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerDeliveryReservationRequest {
    pub requester: WorkerDeliveryRequester,
    pub target_session_id: String,
    pub input: WorkerDeliveryInput,
    /// Optional pre-captured target `event_offset` cancellation boundary.
    /// When `None`, the target Session's current `MAX(event_offset)` is captured at commit.
    pub authorization_boundary: Option<WorkerDeliveryBoundary>,
}

/// Verified original author of the delivered message content.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum WorkerDeliveryAuthor {
    User { user_id: String },
    Agent { agent_id: String },
}

/// Durable admission state of one reserved delivery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerDeliveryReceiptStatus {
    Pending,
    Admitted { turn: AgentTurnRef },
    Rejected { reason: String },
}

/// Receipt returned upon durable reservation commit or idempotent replay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerDeliveryReceipt {
    pub delivery_id: String,
    pub message_id: String,
    pub target_session_id: String,
    pub fifo_seq: i64,
    pub status: WorkerDeliveryReceiptStatus,
    pub author: WorkerDeliveryAuthor,
    pub chain_root_delivery_id: String,
    pub parent_delivery_id: Option<String>,
    pub caller_generation: Option<u64>,
    pub target_generation: u64,
    pub forward_source_generation: Option<u64>,
    pub authorized_after_event_seq: i64,
}

/// Full durable delivery reservation record for Worker-local inspection.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerDeliveryRecord {
    pub receipt: WorkerDeliveryReceipt,
    pub text: String,
    pub forward_source_turn: Option<AgentTurnRef>,
    pub chain_hop_count: u32,
    pub created_at: i64,
}

#[derive(serde::Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub(super) enum DeliveryDedupKey<'a> {
    Client {
        user_id: &'a str,
        client_request_id: &'a str,
    },
    Tool {
        user_id: &'a str,
        caller_session_id: &'a str,
        caller_turn_id: &'a str,
        call_id: &'a str,
    },
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DeliveryFingerprint<'a> {
    pub version: u8,
    pub requester: &'a WorkerDeliveryRequester,
    pub target_session_id: &'a str,
    pub input: &'a WorkerDeliveryInput,
    pub authorization_boundary: Option<WorkerDeliveryBoundary>,
}

#[derive(sqlx::FromRow)]
pub(super) struct StoredReceiptRow {
    pub fifo_seq: i64,
    pub delivery_id: String,
    pub request_fingerprint: String,
    pub caller_generation: Option<i64>,
    pub target_session_id: String,
    pub target_generation: i64,
    pub authorized_after_event_seq: i64,
    pub chain_root_delivery_id: String,
    pub parent_delivery_id: Option<String>,
    pub message_id: String,
    pub author_json: String,
    pub forward_source_generation: Option<i64>,
    pub status: String,
    pub admitted_turn_id: Option<String>,
    pub rejected_reason: Option<String>,
}

#[cfg(test)]
#[derive(sqlx::FromRow)]
pub(super) struct StoredDeliveryRow {
    pub fifo_seq: i64,
    pub delivery_id: String,
    pub request_fingerprint: String,
    pub caller_generation: Option<i64>,
    pub target_session_id: String,
    pub target_generation: i64,
    pub authorized_after_event_seq: i64,
    pub chain_root_delivery_id: String,
    pub parent_delivery_id: Option<String>,
    pub message_id: String,
    pub author_json: String,
    pub message_text: String,
    pub forward_source_session_id: Option<String>,
    pub forward_source_turn_id: Option<String>,
    pub forward_source_generation: Option<i64>,
    pub status: String,
    pub admitted_turn_id: Option<String>,
    pub rejected_reason: Option<String>,
    pub created_at: i64,
    pub hop_count: i64,
}

pub(super) struct ValidatedPrimarySession {
    pub binding: AgentSessionContext,
    pub generation: u64,
    pub active_turn_id: Option<String>,
}

pub(super) struct ResolvedContent {
    pub input_kind: &'static str,
    pub message_id: String,
    pub author: WorkerDeliveryAuthor,
    pub text: String,
    pub forward_source_session_id: Option<String>,
    pub forward_source_turn_id: Option<String>,
    pub forward_source_generation: Option<u64>,
}

pub(super) struct ResolvedChain {
    pub chain_root_delivery_id: String,
    pub parent_delivery_id: Option<String>,
}

impl StoredReceiptRow {
    pub(super) fn into_receipt(self) -> TalosResult<WorkerDeliveryReceipt> {
        let status = match self.status.as_str() {
            "pending" => WorkerDeliveryReceiptStatus::Pending,
            "admitted" => WorkerDeliveryReceiptStatus::Admitted {
                turn: AgentTurnRef::new(
                    &self.target_session_id,
                    self.admitted_turn_id.ok_or_else(|| {
                        TalosError::internal("Admitted delivery is missing its Turn ID.")
                    })?,
                ),
            },
            "rejected" => WorkerDeliveryReceiptStatus::Rejected {
                reason: self.rejected_reason.ok_or_else(|| {
                    TalosError::internal("Rejected delivery is missing its reason.")
                })?,
            },
            _ => {
                return Err(TalosError::internal(
                    "Worker delivery has an unknown status.",
                ));
            }
        };
        let author: WorkerDeliveryAuthor = decode(&self.author_json)?;
        Ok(WorkerDeliveryReceipt {
            delivery_id: self.delivery_id,
            message_id: self.message_id,
            target_session_id: self.target_session_id,
            fifo_seq: self.fifo_seq,
            status,
            author,
            chain_root_delivery_id: self.chain_root_delivery_id,
            parent_delivery_id: self.parent_delivery_id,
            caller_generation: self.caller_generation.map(|value| value as u64),
            target_generation: self.target_generation as u64,
            forward_source_generation: self.forward_source_generation.map(|value| value as u64),
            authorized_after_event_seq: self.authorized_after_event_seq,
        })
    }
}
