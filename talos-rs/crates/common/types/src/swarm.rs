//! Shared Swarm plan and owner board projections.
use serde::{Deserialize, Serialize};
pub const MAX_PLAN_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_PAGE_SIZE: u32 = 50;
pub const MAX_BODY_BYTES: usize = 4096;

pub const MAX_MEMBER_ID_BYTES: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct SwarmPlan {
    pub members: Vec<PlanMember>,
    pub success_criteria: Vec<String>,
    pub cost_warning: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SwarmPlanMember")]
#[ts(rename = "SwarmPlanMember", rename_all = "camelCase")]
pub struct PlanMember {
    pub member_id: String,
    pub name: String,
    pub responsibility: String,
    pub role: MemberRole,
    pub depends_on: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SwarmMemberRole")]
#[ts(rename = "SwarmMemberRole", rename_all = "camelCase")]
pub enum MemberRole {
    Worker,
    Verifier,
    Integrator,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SwarmRevision")]
#[ts(rename = "SwarmRevision", rename_all = "camelCase")]
pub struct Revision {
    #[ts(type = "number")]
    pub objective_revision: u64,
    #[ts(type = "number")]
    pub plan_revision: u64,
}

#[derive(
    Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SwarmBoardPageRequest")]
#[ts(rename = "SwarmBoardPageRequest", rename_all = "camelCase")]
pub struct BoardPageRequest {
    #[ts(type = "number | null")]
    pub after_seq: Option<u64>,
    #[ts(type = "number | null")]
    pub before_seq: Option<u64>,
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SwarmBoardPost")]
#[ts(rename = "SwarmBoardPost", rename_all = "camelCase")]
pub struct BoardPost {
    #[ts(type = "number")]
    pub seq: u64,
    pub sender: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SwarmBoardPage")]
#[ts(rename = "SwarmBoardPage", rename_all = "camelCase")]
pub struct BoardPage {
    pub posts: Vec<BoardPost>,
    #[ts(type = "number")]
    pub latest_seq: u64,
    pub has_more: bool,
}

mod control;
pub use control::*;
