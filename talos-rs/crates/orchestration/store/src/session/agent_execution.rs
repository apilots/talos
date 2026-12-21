use async_trait::async_trait;
use talos_agent_api::{AgentEvent, AgentTurnRef, TimelineEventPayload};
use talos_error::{TalosError, TalosResult};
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

/// Delivery checkpoints and settlement receipts for committed Worker facts.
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
}
