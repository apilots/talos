#[cfg(test)]
use talos_agent_api::TimelineActiveTurn;
use talos_agent_api::TimelineEvent;
#[cfg(test)]
use talos_store::session::AgentActiveTurnRecord;
use talos_store::session::TimelineEventRecord;

use super::TimelineEventId;

pub(crate) fn map_timeline_record(record: impl Into<TimelineEventRecord>) -> TimelineEvent {
    let record = record.into();
    TimelineEvent {
        event_id: TimelineEventId::from_seq(record.event_seq).to_string(),
        event_seq: record.event_seq,
        persisted_at: record.persisted_at,
        event: record.event,
    }
}

#[cfg(test)]
pub(crate) fn map_timeline_active_turn(record: AgentActiveTurnRecord) -> TimelineActiveTurn {
    TimelineActiveTurn {
        automation_input: None,
        identity: record.identity,
        initial_message_id: record.initial_message_id,
        state: record.state,
        cancellation_requested: record.cancellation_requested,
        last_event_id: TimelineEventId::from_seq(record.last_event_seq).to_string(),
        updated_at: record.updated_at,
    }
}
