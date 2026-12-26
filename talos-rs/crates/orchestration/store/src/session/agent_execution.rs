use talos_agent_api::{AgentEvent, AgentTurnRef, TimelineEventPayload};

/// Store metadata for either execution or product facts; Service owns wire IDs.
#[derive(Debug, Clone, PartialEq)]
pub struct TimelineEventRecord<E = TimelineEventPayload> {
    pub event_seq: i64,
    pub persisted_at: i64,
    pub event: E,
}

/// Public cursor metadata. Only Server notices carry a body on this path.
#[derive(Debug, Clone, PartialEq)]
pub struct TimelinePosition {
    pub execution_event_offset: Option<i64>,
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
