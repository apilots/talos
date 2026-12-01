//! Provider-reported Session presentation never contributes to Talos billing or Turn lifecycle.

use std::collections::HashSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_with::serde_as;
use talos_error::{ErrorCode, TalosError, TalosResult};
use ts_rs::TS;

pub const MAX_SESSION_NOTICES: usize = 64;

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum AgentSessionConnectionState {
    #[default]
    Unknown,
    Connected,
    Disconnected,
}

/// Current provider-owned plans and usage, plus bounded recent notices and compactions.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentSessionPresentation {
    pub plans: Vec<AgentSessionPlan>,
    pub usage: Option<AgentSessionUsage>,
    pub notices: Vec<AgentSessionNotice>,
    pub compactions: Vec<AgentSessionCompaction>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentSessionPlan {
    pub plan_id: String,
    pub content: AgentSessionPlanContent,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(tag = "type", content = "data", rename_all = "camelCase")]
pub enum AgentSessionPlanContent {
    Items(Vec<AgentSessionPlanEntry>),
    Markdown(String),
    Unsupported { kind: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentSessionPlanEntry {
    pub content: String,
    pub priority: AgentSessionPlanPriority,
    pub status: AgentSessionPlanStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(tag = "type", content = "data", rename_all = "camelCase")]
pub enum AgentSessionPlanPriority {
    High,
    Medium,
    Low,
    Other(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(tag = "type", content = "data", rename_all = "camelCase")]
pub enum AgentSessionPlanStatus {
    Pending,
    Running,
    Completed,
    Cancelled,
    Other(String),
}

#[serde_as]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentSessionUsage {
    #[serde_as(as = "Option<serde_with::DisplayFromStr>")]
    #[schemars(with = "Option<String>")]
    #[ts(type = "string | null")]
    pub used: Option<u64>,
    #[serde_as(as = "Option<serde_with::DisplayFromStr>")]
    #[schemars(with = "Option<String>")]
    #[ts(type = "string | null")]
    pub size: Option<u64>,
    pub cost: Option<AgentSessionCost>,
    /// Actual provider end-of-foreground usage, independent of context-window usage.
    pub tokens: Option<AgentExternalTokenUsage>,
}

/// Source floating-point amount and vendor unit, without currency or billing conversion.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentSessionCost {
    pub amount: f64,
    pub currency: String,
}

#[serde_as]
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentExternalTokenUsage {
    #[serde_as(as = "Option<serde_with::DisplayFromStr>")]
    #[schemars(with = "Option<String>")]
    #[ts(type = "string | null")]
    pub total_tokens: Option<u64>,
    #[serde_as(as = "Option<serde_with::DisplayFromStr>")]
    #[schemars(with = "Option<String>")]
    #[ts(type = "string | null")]
    pub input_tokens: Option<u64>,
    #[serde_as(as = "Option<serde_with::DisplayFromStr>")]
    #[schemars(with = "Option<String>")]
    #[ts(type = "string | null")]
    pub output_tokens: Option<u64>,
    #[serde_as(as = "Option<serde_with::DisplayFromStr>")]
    #[schemars(with = "Option<String>")]
    #[ts(type = "string | null")]
    pub thought_tokens: Option<u64>,
    #[serde_as(as = "Option<serde_with::DisplayFromStr>")]
    #[schemars(with = "Option<String>")]
    #[ts(type = "string | null")]
    pub cached_read_tokens: Option<u64>,
    #[serde_as(as = "Option<serde_with::DisplayFromStr>")]
    #[schemars(with = "Option<String>")]
    #[ts(type = "string | null")]
    pub cached_write_tokens: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentSessionNotice {
    pub severity: AgentSessionNoticeSeverity,
    pub title: String,
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(tag = "type", content = "data", rename_all = "camelCase")]
pub enum AgentSessionNoticeSeverity {
    Info,
    Warning,
    Error,
    Other(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentSessionCompaction {
    pub compaction_id: String,
    pub status: AgentSessionCompactionStatus,
    pub summary: Vec<talos_types::TalosContentItem>,
    /// Agent-authored user-facing error text, never a diagnostic Display value.
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(tag = "type", content = "data", rename_all = "camelCase")]
pub enum AgentSessionCompactionStatus {
    Running,
    Completed,
    Failed,
    Cancelled,
    Other(String),
}

impl AgentSessionPresentation {
    pub(crate) fn validate(&self) -> TalosResult<usize> {
        if self.notices.len() > MAX_SESSION_NOTICES {
            return Err(TalosError::new(
                ErrorCode::SessionBudgetExceeded,
                "Session notices exceed their retained limit.",
            ));
        }
        let mut plans = HashSet::new();
        for plan in &self.plans {
            if plan.plan_id.trim().is_empty() || !plans.insert(&plan.plan_id) {
                return Err(invalid());
            }
        }
        let mut compactions = HashSet::new();
        for compaction in &self.compactions {
            if compaction.compaction_id.trim().is_empty()
                || !compactions.insert(&compaction.compaction_id)
            {
                return Err(invalid());
            }
        }
        if self
            .notices
            .iter()
            .any(|notice| notice.title.trim().is_empty())
            || self
                .usage
                .as_ref()
                .and_then(|usage| usage.cost.as_ref())
                .is_some_and(|cost| !cost.amount.is_finite() || cost.currency.trim().is_empty())
        {
            return Err(invalid());
        }
        Ok(self.plans.len()
            + self.notices.len()
            + self.compactions.len()
            + self
                .plans
                .iter()
                .map(|plan| match &plan.content {
                    AgentSessionPlanContent::Items(items) => items.len(),
                    _ => 0,
                })
                .sum::<usize>()
            + self
                .compactions
                .iter()
                .map(|compaction| compaction.summary.len())
                .sum::<usize>())
    }
}

fn invalid() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "Session presentation contains invalid reported state.",
    )
}

#[cfg(test)]
#[path = "session_presentation_tests.rs"]
mod tests;
