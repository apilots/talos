use crate::model::ModelSelection;
use crate::{AgentUserInput, UserPermissionMode};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use ts_rs::TS;

/// Selects Git placement on the Session's execution Worker before a Turn.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[ts(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum GitPlacement {
    CheckoutBranch {
        name: String,
    },
    CreateBranch {
        name: String,
        #[serde(default)]
        #[ts(optional)]
        #[schemars(rename = "baseRef")]
        base_ref: Option<String>,
    },
    CreateWorktree {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        #[schemars(rename = "branchName")]
        branch_name: Option<String>,
        #[serde(default)]
        #[ts(optional)]
        #[schemars(rename = "baseRef")]
        base_ref: Option<String>,
    },
    BindWorktree {
        #[ts(type = "string")]
        checkout: PathBuf,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
/// Request payload used by clients to start a turn in a session.
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct StartTurnRequest {
    /// Explicit Agent on the selected Worker when creating a Session; immutable thereafter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub agent_id: Option<String>,
    /// Omitted or null preserves the existing target selection.
    #[serde(default, rename = "nodeId")]
    #[ts(rename = "nodeId", optional)]
    pub node_id: Option<String>,
    pub session_id: String,
    pub input: AgentUserInput,
    /// Omitted or null placement keeps the current checkout.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub git_placement: Option<GitPlacement>,
    #[serde(default)]
    #[ts(type = "ModelSelection | null")]
    /// Explicit model selection for this turn; absent means use the session or configured default.
    pub model_selection: Option<ModelSelection>,
    #[serde(default)]
    #[ts(type = "UserPermissionMode | null")]
    /// Permission override used only when this request creates a missing session.
    pub user_permission_mode: Option<UserPermissionMode>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub project_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable, type = "string | null")]
    pub current_directory: Option<PathBuf>,
    #[serde(default)]
    #[ts(type = "string | null")]
    pub client_request_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct RetryTurnRequest {
    pub session_id: String,
    pub input: AgentUserInput,
    pub client_message_id: String,
    pub retry_of_message_id: String,
    /// Echo the timeline token when retrying on a sleeping Worker.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub retry_wake_token: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct SubscribeTimelineRequest {
    pub session_id: String,
    #[serde(default)]
    pub turn_id: Option<String>,
    #[serde(default)]
    pub since_event_id: Option<String>,
    #[serde(default)]
    pub replay_limit: Option<usize>,
    #[serde(default)]
    pub close_when_idle: Option<bool>,
    #[serde(default)]
    pub close_on_terminal: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct RecoverTimelineRequest {
    pub session_id: String,
    #[serde(default)]
    pub after_event_id: Option<String>,
    #[serde(default)]
    pub replay_limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct SubscribeTimelineResponse {
    pub subscription_id: String,
    pub session_id: String,
    #[serde(default)]
    pub high_water_mark_event_id: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub enum TurnCommandStatus {
    Pending,
    Accepted,
    Failed,
    FailedNoFirstEvent,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct StartTurnResponse {
    pub request_id: String,
    #[serde(default)]
    pub message_id: Option<String>,
    pub session_id: String,
    pub turn_id: String,
    pub status: TurnCommandStatus,
}

/// The current product command that owns one durable idempotency namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
pub enum IdempotentCommand {
    TurnSubmission,
    TurnInput,
}

impl IdempotentCommand {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TurnSubmission => "turn_submission",
            Self::TurnInput => "turn_input",
        }
    }
}
