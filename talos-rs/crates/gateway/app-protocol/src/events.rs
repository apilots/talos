use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use talos_agent_api::{AgentEventPayload, TimelineEvent, TimelineEventPayload};
use ts_rs::TS;

pub type EventSubscriptionId = String;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub struct TimelineEventNotification {
    pub subscription_id: EventSubscriptionId,
    pub event: TimelineEvent,
}

/// Return the single wire method used by JSON-RPC and SSE for one Agent event.
pub fn timeline_event_method(payload: &TimelineEventPayload) -> &'static str {
    let event = match payload {
        TimelineEventPayload::Agent(event) => event,
        TimelineEventPayload::SystemNotice(_) => return "timeline/systemNotice",
    };
    match &event.payload {
        AgentEventPayload::SteeringSubmitted(_) => "timeline/steering/submitted",
        AgentEventPayload::TurnStarted(_) => "timeline/turn/started",
        AgentEventPayload::MessageStarted(_) => "timeline/message/started",
        AgentEventPayload::MessageBlockStarted(_) => "timeline/message/block/started",
        AgentEventPayload::MessageBlockDelta(_) => "timeline/message/block/delta",
        AgentEventPayload::MessageBlockCompleted(_) => "timeline/message/block/completed",
        AgentEventPayload::MessageSnapshot(_) => "timeline/message/snapshot",
        AgentEventPayload::MessageCompleted(_) => "timeline/message/completed",
        AgentEventPayload::UserActionRequested(_) => "timeline/userActionRequested",
        AgentEventPayload::WaitingForInput(_) => "timeline/waiting_for_input",
        AgentEventPayload::MetricsUpdated(_) => "timeline/metrics/updated",
        AgentEventPayload::TurnCompleted(_) => "timeline/turn/completed",
        AgentEventPayload::TurnFailed(_) => "timeline/turn/failed",
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub struct SubscriptionTerminatedNotification {
    pub subscription_id: EventSubscriptionId,
    pub session_id: String,
    pub reason: SubscriptionTerminatedReason,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error: Option<talos_error::ApiError>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
pub struct ConfigWarningEvent {
    pub code: String,
    pub message: String,
}

pub use talos_types::{SubscriptionTerminatedEvent, SubscriptionTerminatedReason};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub struct SubscribedActiveTurnChanged {
    pub subscription_id: EventSubscriptionId,
    #[serde(flatten)]
    pub change: talos_agent_api::SessionActiveTurnChangedNotification,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub struct SubscribedMessageQueueChanged {
    pub subscription_id: EventSubscriptionId,
    #[serde(flatten)]
    pub change: talos_types::MessageQueueChangedNotification,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub struct SubscribedAutomationChanged {
    pub subscription_id: EventSubscriptionId,
    #[serde(flatten)]
    pub change: talos_types::AutomationChangedNotification,
}
