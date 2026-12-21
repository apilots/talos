use talos_agent_api::TimelineEvent;
use talos_store::session::TimelineEventRecord;

use super::TimelineEventId;

pub(crate) fn map_timeline_record(record: impl Into<TimelineEventRecord>) -> TimelineEvent {
    let record = record.into();
    TimelineEvent {
        retry_wake_token: None,
        event_id: TimelineEventId::from_seq(record.event_seq).to_string(),
        event_seq: record.event_seq,
        persisted_at: record.persisted_at,
        event: record.event,
    }
}
