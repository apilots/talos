//! Public `app-protocol` / Gateway / SDK request and response DTOs for Swarms.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::domain::{SwarmBoardPost, SwarmBudget, SwarmMemberInfo, SwarmSummary};
use crate::ModelSelection;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SwarmStartRequest {
    pub coordinator_session_id: String,
    pub client_request_id: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub title: Option<String>,
    pub objective: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub max_concurrency: Option<u32>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub budget: Option<SwarmBudget>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct SwarmStartResponse {
    pub swarm: SwarmSummary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SwarmConfirmRequest {
    pub coordinator_session_id: String,
    pub swarm_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct SwarmConfirmResponse {
    pub swarm: SwarmSummary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SwarmListRequest {
    pub coordinator_session_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct SwarmListResponse {
    pub swarms: Vec<SwarmSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SwarmGetRequest {
    pub coordinator_session_id: String,
    pub swarm_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct SwarmGetResponse {
    pub swarm: SwarmSummary,
    pub members: Vec<SwarmMemberInfo>,
    pub pending_approval_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SwarmBoardListRequest {
    pub coordinator_session_id: String,
    pub swarm_id: String,
    #[serde(default)]
    #[ts(type = "number | null", optional = nullable)]
    pub after_seq: Option<u64>,
    #[serde(default)]
    #[ts(type = "number | null", optional = nullable)]
    pub before_seq: Option<u64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub limit: Option<u32>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub sender: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub recipient: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct SwarmBoardListResponse {
    pub swarm_id: String,
    #[ts(type = "number")]
    pub latest_seq: u64,
    pub posts: Vec<SwarmBoardPost>,
    pub has_more: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SwarmMessageMemberRequest {
    pub coordinator_session_id: String,
    pub swarm_id: String,
    pub member_name: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct SwarmMessageMemberResponse {
    pub swarm_id: String,
    pub member_name: String,
    pub session_id: String,
    pub turn_id: Option<String>,
    pub accepted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SwarmMemberModelRequest {
    pub coordinator_session_id: String,
    pub swarm_id: String,
    pub member_name: String,
    pub model_selection: ModelSelection,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct SwarmMemberModelResponse {
    pub member: SwarmMemberInfo,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SwarmCancelRequest {
    pub coordinator_session_id: String,
    pub swarm_id: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct SwarmCancelResponse {
    pub swarm: SwarmSummary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SwarmResumeRequest {
    pub coordinator_session_id: String,
    pub swarm_id: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub title: Option<String>,
    pub objective: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub max_concurrency: Option<u32>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub budget: Option<SwarmBudget>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct SwarmResumeResponse {
    pub swarm: SwarmSummary,
    #[ts(type = "number")]
    pub resumed_seq: u64,
    pub standing_members: Vec<String>,
}

/// Internal Worker guard, not a client-facing command.
pub struct SwarmSessionGuardRequest {
    pub coordinator_session_id: String,
    pub member_session_id: Option<String>,
}
