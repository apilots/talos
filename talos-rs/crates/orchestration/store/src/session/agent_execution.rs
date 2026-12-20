use async_trait::async_trait;
use talos_agent_api::{AgentEvent, AgentTurnRef, TimelineEventPayload};
use talos_error::{TalosError, TalosResult};
pub use talos_types::IdempotentCommand;
use talos_types::TurnCommandStatus;

pub(crate) mod idempotency;
mod sqlite;

/// Store metadata for either execution or product facts; Service owns wire IDs.
#[derive(Debug, Clone, PartialEq)]
pub struct TimelineEventRecord<E = TimelineEventPayload> {
    pub event_seq: i64,
    pub persisted_at: i64,
    pub event: E,
}

/// Public cursor metadata. Only Server notices carry a body on this path.
pub struct TimelinePosition {
    pub identity: AgentTurnRef,
    pub sequence: Option<u64>,
    pub terminal: bool,
    pub notice: Option<TimelineEventRecord>,
    pub event_seq: i64,
    pub persisted_at: i64,
}

/// Agent-only reads never include product notices.
pub type AgentEventRecord = TimelineEventRecord<AgentEvent>;

impl From<AgentEventRecord> for TimelineEventRecord {
    fn from(record: AgentEventRecord) -> Self {
        Self {
            event_seq: record.event_seq,
            persisted_at: record.persisted_at,
            event: TimelineEventPayload::Agent(record.event),
        }
    }
}

/// Stable identities allocated before one idempotent command reaches the Agent runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandReservation {
    pub session_id: String,
    pub command: IdempotentCommand,
    pub idempotency_key: String,
    pub request_hash: String,
    pub request_id: String,
    pub turn_id: String,
    pub message_id: String,
    pub lease_id: String,
    pub now: i64,
    pub lease_expires_at: i64,
    pub record_expires_at: Option<i64>,
}

/// Exact lease that a named Store transaction must compare before committing a command.
/// Actual durable effects determine whether a failed command can be retried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandRelease {
    Discard,
    Retain,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandLease {
    /// True only when the Store transferred an expired original reservation.
    pub reclaimed: bool,
    /// Original reservation time; stable across lease reclaims, never sent to Worker.
    pub created_at: i64,
    pub session_id: String,
    pub command: IdempotentCommand,
    pub idempotency_key: String,
    pub request_id: String,
    pub turn_id: String,
    pub message_id: String,
    pub lease_id: String,
}

/// Private normalized persistence record for one idempotent product command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdempotencyRecord {
    pub session_id: String,
    pub command: IdempotentCommand,
    pub idempotency_key: String,
    pub request_hash: String,
    pub request_id: String,
    pub turn_id: String,
    pub message_id: Option<String>,
    pub outcome: Option<TurnCommandStatus>,
    pub lease_expires_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
    pub record_expires_at: Option<i64>,
}

/// Result of reserving one exact idempotent command identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdempotencyReservation {
    Reserved(CommandLease),
    Completed(IdempotencyRecord),
    InProgress,
}

/// Command leases and settlement receipts for committed Worker facts.
#[async_trait]
pub trait AgentExecutionStore: Send + Sync {
    async fn delivery_cursor(
        &self,
        _session_id: &str,
    ) -> TalosResult<Option<agent_protocol::AgentSessionEventCursor>> {
        Err(TalosError::new(
            talos_error::ErrorCode::ServiceUnavailable,
            "Worker event delivery is unavailable",
        ))
    }

    /// Advance the delivery checkpoint together with unacknowledged settlement receipts.
    async fn commit_delivery(
        &self,
        _params: super::DeliveryParams,
    ) -> TalosResult<super::DeliveryCommit> {
        Err(TalosError::new(
            talos_error::ErrorCode::ServiceUnavailable,
            "Worker event delivery is unavailable",
        ))
    }

    async fn pending_worker_settlements(
        &self,
        _session_id: &str,
    ) -> TalosResult<Vec<super::SettlementReceipt>> {
        Err(TalosError::new(
            talos_error::ErrorCode::ServiceUnavailable,
            "Worker settlement delivery is unavailable",
        ))
    }

    async fn complete_worker_settlement(
        &self,
        _cursor: &agent_protocol::AgentSessionEventCursor,
    ) -> TalosResult<()> {
        Err(TalosError::new(
            talos_error::ErrorCode::ServiceUnavailable,
            "Worker settlement delivery is unavailable",
        ))
    }

    /// Observe the Session reset generation around multi-query canonical history reads.
    /// Stores without destructive resets may leave this unsupported. Persistent
    /// implementations must advance it atomically with removal of canonical facts.
    async fn history_generation(&self, _session_id: &str) -> TalosResult<Option<u64>> {
        Ok(None)
    }

    #[cfg(any(test, feature = "test-support"))]
    async fn test_journal(&self) -> &crate::test_support::Journal;

    /// Reserve, replay, repair, or reclaim one idempotent product command.
    async fn reserve_command(
        &self,
        reservation: CommandReservation,
    ) -> TalosResult<IdempotencyReservation>;

    /// Release an uncommitted lease after a pre-admission failure.
    async fn release_command(
        &self,
        lease: CommandLease,
        disposition: CommandRelease,
    ) -> TalosResult<()>;
}

fn execution_conflict(message: impl Into<String>) -> TalosError {
    TalosError::new(talos_error::ErrorCode::Conflict, message.into())
}

#[cfg(test)]
#[path = "agent_execution_tests.rs"]
mod tests;
