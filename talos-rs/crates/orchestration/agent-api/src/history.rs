use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{AgentRunResult, AgentTurnRef};

/// One terminal Turn in canonical Session history.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionHistoryTurn {
    /// Exact admitted automation Input; later User Steer messages remain ordinary.
    #[serde(default)]
    pub automation_input: Option<talos_types::AutomationInputOrigin>,
    pub identity: AgentTurnRef,
    pub result: AgentRunResult,
    /// Product notices do not alter execution results or Provider continuation state.
    pub notices: Vec<crate::TimelineEvent>,
    #[ts(type = "number")]
    pub completed_event_seq: i64,
    #[ts(type = "number")]
    pub completed_at: i64,
}

/// Bounded canonical Session history shared by every transport and SDK.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionHistoryResponse {
    pub data: Vec<SessionHistoryTurn>,
    /// An admission can stop after a placement notice without starting an Agent Turn.
    /// This page carries those notices through its completed Turn replay boundary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub placement_notices: Option<Vec<crate::TimelineEvent>>,
    pub next_cursor: Option<String>,
    /// Exclusive Timeline replay boundary for the completed Turns in this page.
    /// Clients must finish pagination before using the final page's boundary.
    /// This never advances past unfinished execution; null means no completed Turn.
    pub last_stable_event_id: Option<String>,
}
