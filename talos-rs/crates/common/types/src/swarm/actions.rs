//! Tool actions and `SwarmControl` SPI request/result contracts.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::api::SwarmBoardListResponse;
use super::domain::{
    SwarmBoardPost, SwarmBoardPostKind, SwarmBoardPostOutcome, SwarmBudget, SwarmEvidence,
    SwarmLandingEvidence, SwarmMemberInfo, SwarmMemberRole, SwarmPlanMemberSpec, SwarmSummary,
    SwarmWorkspaceMode,
};
use crate::{AgentCaller, ModelSelection};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    deny_unknown_fields,
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SwarmManagementAction {
    PlanPreview {
        objective: String,
        #[serde(default)]
        success_criteria: Vec<String>,
        #[serde(default)]
        members: Vec<SwarmPlanMemberSpec>,
        #[serde(default)]
        max_concurrency: Option<u32>,
        #[serde(default)]
        budget: Option<SwarmBudget>,
        #[serde(default)]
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
        #[serde(default)]
        model_selection: Option<ModelSelection>,
        #[serde(default)]
        workspace_mode: Option<SwarmWorkspaceMode>,
        #[serde(default)]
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
        member_name: String,
        model_selection: ModelSelection,
    },
    Land {
        member_name: String,
        #[serde(default)]
        commit_message: Option<String>,
    },
    Kill {
        member_name: String,
        #[serde(default)]
        force_discard: bool,
    },
    Complete {
        summary: String,
        #[serde(default)]
        failed: bool,
        #[serde(default)]
        failed_checks: Vec<String>,
        #[serde(default)]
        skipped_checks: Vec<String>,
        #[serde(default)]
        open_blockers: Vec<String>,
        #[serde(default)]
        evidence: Option<SwarmEvidence>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SwarmBoardPostArgs {
    #[serde(default)]
    pub recipients: Vec<String>,
    pub kind: SwarmBoardPostKind,
    #[serde(default)]
    pub outcome: Option<SwarmBoardPostOutcome>,
    #[serde(default)]
    pub reply_to_seq: Option<u64>,
    pub body: String,
    #[serde(default)]
    pub evidence: Option<SwarmEvidence>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SwarmBoardReadArgs {
    #[serde(default)]
    pub after_seq: Option<u64>,
    #[serde(default)]
    pub before_seq: Option<u64>,
    #[serde(default)]
    pub limit: Option<u32>,
    #[serde(default)]
    pub sender: Option<String>,
    #[serde(default)]
    pub recipient: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SwarmAction {
    Management(SwarmManagementAction),
    BoardPost(SwarmBoardPostArgs),
    BoardRead(SwarmBoardReadArgs),
}

impl From<SwarmManagementAction> for SwarmAction {
    fn from(action: SwarmManagementAction) -> Self {
        Self::Management(action)
    }
}

impl From<SwarmBoardPostArgs> for SwarmAction {
    fn from(args: SwarmBoardPostArgs) -> Self {
        Self::BoardPost(args)
    }
}

impl From<SwarmBoardReadArgs> for SwarmAction {
    fn from(args: SwarmBoardReadArgs) -> Self {
        Self::BoardRead(args)
    }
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
        swarm_id: String,
        added_members: Vec<SwarmMemberInfo>,
        brief_seq: u64,
    },
    Status {
        swarm: SwarmSummary,
        members: Vec<SwarmMemberInfo>,
        pending_approval_count: u32,
    },
    Model {
        member: SwarmMemberInfo,
    },
    Land {
        swarm_id: String,
        member_name: String,
        landing: SwarmLandingEvidence,
        post_seq: u64,
    },
    Kill {
        member: SwarmMemberInfo,
    },
    Complete {
        swarm: SwarmSummary,
        summary_seq: u64,
    },
    BoardPost {
        post: SwarmBoardPost,
    },
    BoardRead {
        page: SwarmBoardListResponse,
    },
}
