use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Reason a run entered the context compaction maintenance stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
pub enum ContextCompactionTrigger {
    UserRequested,
    ThresholdExceeded,
    HardThresholdExceeded,
    BudgetExceeded,
    HistorySectionsDropped,
    WorkingContextExceeded,
}

/// Current stage of a context compaction timeline item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
pub enum ContextCompactionStage {
    Preparing,
    Summarizing,
    RebuildingPrompt,
    Trimming,
    Completed,
    Failed,
}

/// Terminal result of a context compaction maintenance item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
pub enum ContextCompactionOutcome {
    Applied,
    NoChanges,
    RejectedMissingSummary,
    TrimmedFallbackApplied,
    FailedContextStillTooLarge,
    FailedProviderError,
    FailedInternalError,
}

pub use agent_pb::CompactionMetrics as ContextCompactionMetrics;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct EventUnsubscribeRequest {
    pub subscription_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct EventUnsubscribeResponse {
    pub subscription_id: String,
    pub unsubscribed: bool,
}
