use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::events::{SubscriptionTerminatedNotification, TimelineEventNotification};
use crate::version::ProtocolVersion;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS)]
#[serde(tag = "method", content = "params", rename_all = "snake_case")]
pub enum ServerNotification {
    #[serde(rename = "session/activeTurnChanged")]
    ActiveTurnChanged(crate::events::SubscribedActiveTurnChanged),
    #[serde(rename = "initialized")]
    Initialized(InitializedNotification),
    #[serde(rename = "timeline/turn/started")]
    TimelineTurnStarted(TimelineEventNotification),
    #[serde(rename = "timeline/message/started")]
    TimelineMessageStarted(TimelineEventNotification),
    #[serde(rename = "timeline/message/block/started")]
    TimelineMessageBlockStarted(TimelineEventNotification),
    #[serde(rename = "timeline/message/block/delta")]
    TimelineMessageBlockDelta(TimelineEventNotification),
    #[serde(rename = "timeline/message/block/completed")]
    TimelineMessageBlockCompleted(TimelineEventNotification),
    #[serde(rename = "timeline/message/snapshot")]
    TimelineMessageSnapshot(TimelineEventNotification),
    #[serde(rename = "timeline/message/completed")]
    TimelineMessageCompleted(TimelineEventNotification),
    #[serde(rename = "timeline/userActionRequested")]
    TimelineUserActionRequested(TimelineEventNotification),
    #[serde(rename = "timeline/waiting_for_input")]
    TimelineWaitingForInput(TimelineEventNotification),
    #[serde(rename = "timeline/metrics/updated")]
    TimelineMetricsUpdated(TimelineEventNotification),
    #[serde(rename = "timeline/steering/submitted")]
    TimelineSteeringSubmitted(TimelineEventNotification),
    #[serde(rename = "timeline/turn/completed")]
    TimelineTurnCompleted(TimelineEventNotification),
    #[serde(rename = "timeline/turn/failed")]
    TimelineTurnFailed(TimelineEventNotification),
    #[serde(rename = "timeline/systemNotice")]
    TimelineSystemNotice(TimelineEventNotification),
    #[serde(rename = "subscription/terminated")]
    SubscriptionTerminated(SubscriptionTerminatedNotification),
    #[serde(rename = "messageQueue/changed")]
    MessageQueueChanged(crate::events::SubscribedMessageQueueChanged),
    #[serde(rename = "automation/changed")]
    AutomationChanged(crate::events::SubscribedAutomationChanged),
    #[serde(rename = "desktop/computer/failed")]
    DesktopComputerFailed(talos_error::ApiError),
    #[serde(rename = "desktop/computer/ready")]
    DesktopComputerReady,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
pub struct InitializedNotification {
    pub protocol_version: ProtocolVersion,
}
