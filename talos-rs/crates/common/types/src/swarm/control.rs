use super::{Revision, SwarmPlan};
use serde::{Deserialize, Serialize};

/// Resolved from the authenticated actor and the source Session by Service.
#[derive(Debug, Clone)]
pub struct SwarmOwner {
    pub account_id: String,
    pub computer_id: String,
    pub session_id: String,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS,
)]
#[serde(rename_all = "camelCase")]
#[schemars(rename = "SwarmTaskStatus")]
#[ts(rename = "SwarmTaskStatus", rename_all = "camelCase")]
pub enum TaskStatus {
    Planning,
    PendingConfirmation,
    Active,
    Cancelling,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SwarmReservation")]
#[ts(rename = "SwarmReservation", rename_all = "camelCase")]
pub struct Reservation {
    pub member_id: String,
    pub assignment_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SwarmTaskSnapshot")]
#[ts(rename = "SwarmTaskSnapshot", rename_all = "camelCase")]
pub struct TaskSnapshot {
    pub task_id: String,
    pub revision: Revision,
    pub objective: String,
    pub status: TaskStatus,
    pub plan: Option<SwarmPlan>,
    pub reservations: Vec<Reservation>,
    #[ts(type = "number")]
    pub latest_seq: u64,
}

/// User decisions never appear on the role socket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SwarmOwnerAction")]
#[ts(rename = "SwarmOwnerAction", rename_all = "camelCase")]
pub enum OwnerAction {
    Edit(SwarmPlan),
    Confirm,
    Reject,
    Cancel,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SwarmPlanDecision")]
#[ts(rename = "SwarmPlanDecision", rename_all = "camelCase")]
pub struct PlanDecision {
    pub task_id: String,
    pub client_request_id: String,
    pub expected_revision: Revision,
    pub action: OwnerAction,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct SwarmGetRequest {
    pub session_id: String,
    pub task_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct SwarmBoardListRequest {
    pub session_id: String,
    pub task_id: String,
    pub page: super::BoardPageRequest,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct SwarmDecideRequest {
    pub session_id: String,
    #[serde(deserialize_with = "decode_decision")]
    #[schemars(with = "PlanDecision")]
    pub decision: PlanDecision,
}

// Invalid enum variants or field values may contain private plan text.
fn decode_decision<'de, D: serde::Deserializer<'de>>(decoder: D) -> Result<PlanDecision, D::Error> {
    PlanDecision::deserialize(decoder)
        .map_err(|_| serde::de::Error::custom("Invalid Swarm decision."))
}

impl std::fmt::Debug for SwarmDecideRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SwarmDecideRequest").finish_non_exhaustive()
    }
}
