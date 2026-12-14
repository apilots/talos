//! Tool actions and `SwarmControl` SPI request/result contracts.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::api::SwarmBoardListResponse;
use super::domain::{
    SwarmBoardPost, SwarmBoardPostKind, SwarmBoardPostOutcome, SwarmBudget, SwarmEvidence,
    SwarmLandingEvidence, SwarmMemberInfo, SwarmMemberRole, SwarmPlanMemberSpec, SwarmSummary,
    SwarmWorkspaceMode,
};
use crate::{AgentCaller, ModelSelection};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(deny_unknown_fields)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SwarmAction {
    PlanPreview {
        objective: String,
        #[serde(default, rename = "successCriteria")]
        success_criteria: Vec<String>,
        #[serde(default)]
        members: Vec<SwarmPlanMemberSpec>,
        #[serde(default, rename = "maxConcurrency")]
        max_concurrency: Option<u32>,
        #[serde(default)]
        budget: Option<SwarmBudget>,
        #[serde(default, rename = "costWarning")]
        cost_warning: Option<String>,
        #[serde(default)]
        rationale: Option<String>,
    },
    Add {
        name: String,
        #[serde(default)]
        count: Option<u32>,
        #[serde(default)]
        role: Option<SwarmMemberRole>,
        #[serde(default, rename = "modelSelection")]
        model_selection: Option<ModelSelection>,
        #[serde(default, rename = "workspaceMode")]
        workspace_mode: Option<SwarmWorkspaceMode>,
        #[serde(default, rename = "ownedPaths")]
        owned_paths: Vec<String>,
        #[serde(default)]
        exclusions: Vec<String>,
        #[serde(default)]
        dependencies: Vec<String>,
        #[serde(default)]
        dod: Vec<String>,
        #[serde(default)]
        checks: Vec<String>,
        brief: String,
    },
    Status {},
    Model {
        #[serde(rename = "memberName")]
        member_name: String,
        #[serde(rename = "modelSelection")]
        model_selection: ModelSelection,
    },
    Land {
        #[serde(rename = "memberName")]
        member_name: String,
        #[serde(default, rename = "commitMessage")]
        commit_message: Option<String>,
    },
    Kill {
        #[serde(rename = "memberName")]
        member_name: String,
        #[serde(default, rename = "forceDiscard")]
        force_discard: bool,
    },
    Complete {
        summary: String,
        #[serde(default)]
        failed: bool,
        #[serde(default, rename = "failedChecks")]
        failed_checks: Vec<String>,
        #[serde(default, rename = "skippedChecks")]
        skipped_checks: Vec<String>,
        #[serde(default, rename = "openBlockers")]
        open_blockers: Vec<String>,
        #[serde(default)]
        evidence: Option<SwarmEvidence>,
    },
    BoardPost {
        #[serde(default)]
        recipients: Vec<String>,
        kind: SwarmBoardPostKind,
        #[serde(default)]
        outcome: Option<SwarmBoardPostOutcome>,
        #[serde(default, rename = "replyToSeq")]
        #[ts(type = "number | null", optional = nullable)]
        reply_to_seq: Option<u64>,
        body: String,
        #[serde(default)]
        evidence: Option<SwarmEvidence>,
    },
    BoardRead {
        #[serde(default, rename = "afterSeq")]
        #[ts(type = "number | null", optional = nullable)]
        after_seq: Option<u64>,
        #[serde(default, rename = "beforeSeq")]
        #[ts(type = "number | null", optional = nullable)]
        before_seq: Option<u64>,
        #[serde(default)]
        limit: Option<u32>,
        #[serde(default)]
        sender: Option<String>,
        #[serde(default)]
        recipient: Option<String>,
    },
}

/// Internal Tool/SPI request envelope: caller identity is supplied by the
/// authenticated runtime invocation, never by model arguments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwarmToolRequest {
    pub caller: AgentCaller,
    pub call_id: String,
    pub action: SwarmAction,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(
    tag = "operation",
    content = "result",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SwarmControlResult {
    PlanPreview {
        swarm: SwarmSummary,
    },
    Add {
        #[serde(rename = "swarmId")]
        swarm_id: String,
        #[serde(rename = "addedMembers")]
        added_members: Vec<SwarmMemberInfo>,
        #[serde(rename = "briefSeq")]
        #[ts(type = "number")]
        brief_seq: u64,
    },
    Status {
        swarm: SwarmSummary,
        members: Vec<SwarmMemberInfo>,
        #[serde(rename = "pendingApprovalCount")]
        pending_approval_count: u32,
    },
    Model {
        member: SwarmMemberInfo,
    },
    Land {
        #[serde(rename = "swarmId")]
        swarm_id: String,
        #[serde(rename = "memberName")]
        member_name: String,
        landing: SwarmLandingEvidence,
        #[serde(rename = "postSeq")]
        #[ts(type = "number")]
        post_seq: u64,
    },
    Kill {
        member: SwarmMemberInfo,
    },
    Complete {
        swarm: SwarmSummary,
        #[serde(rename = "summarySeq")]
        #[ts(type = "number")]
        summary_seq: u64,
    },
    BoardPost {
        post: SwarmBoardPost,
    },
    BoardRead {
        page: SwarmBoardListResponse,
    },
}
