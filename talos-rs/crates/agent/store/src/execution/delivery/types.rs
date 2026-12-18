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

/// Original history boundary for immutable forwarded authorship.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct DeliveryAuthorSource {
    pub turn: AgentTurnRef,
    pub generation: u64,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct StoredDeliveryAuthor {
    #[serde(flatten)]
    pub author: WorkerDeliveryAuthor,
    #[serde(default)]
    pub author_source: Option<DeliveryAuthorSource>,
}

impl StoredDeliveryAuthor {
    pub(super) fn source(
        &self,
        session_id: Option<&str>,
        turn_id: Option<&str>,
        generation: Option<i64>,
    ) -> TalosResult<Option<DeliveryAuthorSource>> {
        if let Some(source) = &self.author_source {
            return Ok(Some(source.clone()));
        }
        match (session_id, turn_id, generation) {
            (None, None, None) => Ok(None),
            (Some(session_id), Some(turn_id), Some(generation)) => Ok(Some(DeliveryAuthorSource {
                turn: AgentTurnRef::new(session_id, turn_id),
                generation: u64::try_from(generation)
                    .map_err(|_| TalosError::authorization_denied())?,
            })),
            _ => Err(TalosError::authorization_denied()),
        }
    }
}

/// Verified requester identity for Worker-local delivery attribution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerDeliveryAttributionRequester {
    User { user_id: String },
    Agent { agent_id: String },
}

/// Authorized Worker-local attribution metadata for one delivery ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerDeliveryAttribution {
    pub delivery_id: String,
    pub target_session_id: String,
    pub target_generation: u64,
    pub admitted_turn_id: Option<String>,
    pub requester: WorkerDeliveryAttributionRequester,
    pub message_id: String,
    pub author: WorkerDeliveryAuthor,
    pub forward_source_turn: Option<AgentTurnRef>,
    pub forward_source_generation: Option<u64>,
    pub author_source_turn: Option<AgentTurnRef>,
    pub author_source_generation: Option<u64>,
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

/// Prepared submission IDs persisted before local Harness submission (never expiring while unresolved).
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerDeliveryPreparedIds {
    pub command_key: Option<String>,
    pub request_id: Option<String>,
    pub turn_id: Option<String>,
    pub input_id: Option<String>,
    pub prepared_at: Option<i64>,
    pub submission_state: String,
}

/// Snapshot of a reserved delivery's target Session for local ownership pinning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerDeliveryTargetInfo {
    pub target_session_id: String,
    pub target_generation: u64,
    pub target_binding: Option<AgentSessionContext>,
}

/// Execution context fields captured once when preparing a reserved delivery submission.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkerDeliveryPreparedContext {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_cursor: Option<talos_types::SessionHistoryCursor>,
    pub project_id: Option<String>,
    pub working_directory: Option<std::path::PathBuf>,
    pub environment: Option<talos_types::talos::TalosSessionEnvironment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<talos_types::ModelInfo>,
    pub model_selection: talos_types::ModelSelection,
    pub permission_mode: Option<talos_types::UserPermissionMode>,
}

/// Stable prepared command, Turn, input, and context ready for Worker admission.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkerDeliveryPreparedSubmission {
    pub receipt: WorkerDeliveryReceipt,
    pub target_binding: AgentSessionContext,
    pub command: agent_protocol::AgentCommandIdentity,
    pub turn_id: String,
    pub input_id: String,
    pub message_text: String,
    pub prepared_at: i64,
    pub context: WorkerDeliveryPreparedContext,
}

impl WorkerDeliveryPreparedSubmission {
    /// Build the canonical User `AgentMessage` bound to this prepared delivery admission.
    pub fn canonical_input_message(&self) -> talos_agent_api::AgentMessage {
        super::canonical::canonical_delivery_message(
            &self.input_id,
            &self.turn_id,
            &self.message_text,
            self.prepared_at,
        )
    }

    /// Build the canonical `AgentRunParams` bound to this prepared delivery admission.
    pub fn canonical_run_params(&self) -> agent_protocol::AgentRunParams {
        agent_protocol::AgentRunParams {
            subagent_limit: None,
            command: Some(self.command.clone()),
            automation_origin: None,
            delivery_input: Some(self.receipt.delivery_id.clone()),
            context: agent_protocol::AgentContext {
                tree_identity: talos_types::SessionTreeIdentity::Primary,
                history_cursor: self.context.history_cursor.clone(),
                session: self.target_binding.clone(),
                turn_id: self.turn_id.clone(),
                project_id: self.context.project_id.clone(),
                working_directory: self.context.working_directory.clone(),
                environment: self.context.environment.clone(),
                model: self.context.model.clone(),
                model_selection: self.context.model_selection.clone(),
                permission_mode: self.context.permission_mode,
            },
            input: self.canonical_input_message(),
            intent: agent_protocol::AgentRunIntent::Start,
        }
    }
}

/// Outcome of preparing/reconciling one durable reserved delivery before Harness submission.
#[derive(Debug, Clone, PartialEq)]
pub enum WorkerDeliveryPreparationOutcome {
    Settled(WorkerDeliveryReceipt),
    Pending(WorkerDeliveryReceipt),
    Ready(Box<WorkerDeliveryPreparedSubmission>),
}

/// Deferred policy and execution-context resolution passed into delivery preparation.
#[derive(Debug)]
pub enum WorkerDeliveryContextResolution {
    /// Context and policy resolved cleanly for the target generation.
    Ready(Box<WorkerDeliveryPreparedContext>),
    /// Deterministic policy/scope denial to settle as `Rejected` after invalidation checks.
    PolicyDenied(String),
    /// Deferred transient/configuration error to propagate only if delivery remains eligible.
    DeferredError(TalosError),
}

impl From<Result<WorkerDeliveryPreparedContext, String>> for WorkerDeliveryContextResolution {
    fn from(value: Result<WorkerDeliveryPreparedContext, String>) -> Self {
        match value {
            Ok(context) => Self::Ready(Box::new(context)),
            Err(reason) => Self::PolicyDenied(reason),
        }
    }
}

/// Post-submission reconciliation action for a reserved delivery whose submission failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerDeliverySubmissionOutcome<'a> {
    /// Admission outcome is uncertain (or cannot be proven absent); keep `submitting_uncertain`.
    KeepUncertain,
    /// Submission definitely failed before irreversible admission; restore retryable `prepared`
    /// state while keeping stable prepared IDs, even if another Turn is active on the Session.
    RestorePrepared,
    /// Definite pre-start permanent non-admission (before `permit.consume()`); reject when target
    /// is idle or unavailable, including after a history clear.
    RejectPreStart { reason: &'a str },
    /// Permanent non-admission during/after `permit.consume()`; reject only when target is idle
    /// on the original generation (or missing/retired). Never infer absence from clear.
    RejectIfProvenAbsent { reason: &'a str },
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
    pub author_source: Option<DeliveryAuthorSource>,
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

#[derive(sqlx::FromRow)]
pub(in crate::execution) struct StoredDeliveryAdmissionRow {
    pub fifo_seq: i64,
    pub delivery_id: String,
    pub request_fingerprint: String,
    pub requester_kind: String,
    pub user_id: String,
    pub caller_session_id: Option<String>,
    pub caller_agent_id: Option<String>,
    pub caller_generation: Option<i64>,
    pub target_session_id: String,
    pub target_generation: i64,
    pub authorized_after_event_seq: i64,
    pub chain_root_delivery_id: String,
    pub parent_delivery_id: Option<String>,
    pub input_kind: String,
    pub message_id: String,
    pub author_json: String,
    pub message_text: String,
    pub forward_source_session_id: Option<String>,
    pub forward_source_turn_id: Option<String>,
    pub forward_source_generation: Option<i64>,
    pub status: String,
    pub admitted_turn_id: Option<String>,
    pub rejected_reason: Option<String>,
    pub prepared_command_key: Option<String>,
    pub prepared_request_id: Option<String>,
    pub prepared_turn_id: Option<String>,
    pub prepared_input_id: Option<String>,
    pub prepared_context_json: Option<String>,
    pub prepared_at: Option<i64>,
    pub submission_state: String,
}

pub(in crate::execution) struct StoredPreparedSubmission {
    pub command: agent_protocol::AgentCommandIdentity,
    pub turn_id: String,
    pub input_id: String,
    pub context: WorkerDeliveryPreparedContext,
    pub prepared_at: i64,
}

impl StoredDeliveryAdmissionRow {
    pub(in crate::execution) fn prepared_submission(
        &self,
    ) -> TalosResult<Option<StoredPreparedSubmission>> {
        match (
            self.prepared_command_key.as_deref(),
            self.prepared_request_id.as_deref(),
            self.prepared_turn_id.as_deref(),
            self.prepared_input_id.as_deref(),
            self.prepared_context_json.as_deref(),
            self.prepared_at,
        ) {
            (
                Some(command_key),
                Some(request_id),
                Some(turn_id),
                Some(input_id),
                Some(context_json),
                Some(prepared_at),
            ) => Ok(Some(StoredPreparedSubmission {
                command: agent_protocol::AgentCommandIdentity {
                    command: talos_types::IdempotentCommand::TurnSubmission,
                    idempotency_key: command_key.to_owned(),
                    request_id: request_id.to_owned(),
                },
                turn_id: turn_id.to_owned(),
                input_id: input_id.to_owned(),
                context: decode(context_json)?,
                prepared_at,
            })),
            (None, None, None, None, None, None) => Ok(None),
            _ => Err(TalosError::internal(
                "Worker delivery prepared submission state is incomplete.",
            )),
        }
    }

    pub(in crate::execution) fn to_prepared_submission(
        &self,
        target_binding: AgentSessionContext,
    ) -> TalosResult<Option<WorkerDeliveryPreparedSubmission>> {
        let Some(prepared) = self.prepared_submission()? else {
            return Ok(None);
        };
        Ok(Some(WorkerDeliveryPreparedSubmission {
            receipt: self.to_receipt()?,
            target_binding,
            command: prepared.command,
            turn_id: prepared.turn_id,
            input_id: prepared.input_id,
            message_text: self.message_text.clone(),
            prepared_at: prepared.prepared_at,
            context: prepared.context,
        }))
    }

    pub(super) fn into_receipt(self) -> TalosResult<WorkerDeliveryReceipt> {
        StoredReceiptRow {
            fifo_seq: self.fifo_seq,
            delivery_id: self.delivery_id,
            request_fingerprint: self.request_fingerprint,
            caller_generation: self.caller_generation,
            target_session_id: self.target_session_id,
            target_generation: self.target_generation,
            authorized_after_event_seq: self.authorized_after_event_seq,
            chain_root_delivery_id: self.chain_root_delivery_id,
            parent_delivery_id: self.parent_delivery_id,
            message_id: self.message_id,
            author_json: self.author_json,
            forward_source_generation: self.forward_source_generation,
            status: self.status,
            admitted_turn_id: self.admitted_turn_id,
            rejected_reason: self.rejected_reason,
        }
        .into_receipt()
    }

    pub(super) fn to_receipt(&self) -> TalosResult<WorkerDeliveryReceipt> {
        StoredReceiptRow {
            fifo_seq: self.fifo_seq,
            delivery_id: self.delivery_id.clone(),
            request_fingerprint: self.request_fingerprint.clone(),
            caller_generation: self.caller_generation,
            target_session_id: self.target_session_id.clone(),
            target_generation: self.target_generation,
            authorized_after_event_seq: self.authorized_after_event_seq,
            chain_root_delivery_id: self.chain_root_delivery_id.clone(),
            parent_delivery_id: self.parent_delivery_id.clone(),
            message_id: self.message_id.clone(),
            author_json: self.author_json.clone(),
            forward_source_generation: self.forward_source_generation,
            status: self.status.clone(),
            admitted_turn_id: self.admitted_turn_id.clone(),
            rejected_reason: self.rejected_reason.clone(),
        }
        .into_receipt()
    }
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
