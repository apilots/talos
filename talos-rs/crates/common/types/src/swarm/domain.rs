//! Core Swarm domain enums, summaries, member snapshots, and board post contracts.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{AgentPath, ModelSelection};

pub const DEFAULT_SWARM_MAX_CONCURRENCY: u32 = 4;
pub const SWARM_TOOL_NAME: &str = "swarm";
pub const BOARD_POST_TOOL_NAME: &str = "board_post";
pub const BOARD_READ_TOOL_NAME: &str = "board_read";

/// Invocation-scoped Swarm tool visibility role resolved for a Session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SwarmToolRole {
    #[default]
    Hidden,
    Member,
    Coordinator,
}

impl SwarmToolRole {
    pub fn allows_tool(self, tool_name: &str) -> bool {
        match tool_name {
            SWARM_TOOL_NAME => matches!(self, Self::Coordinator),
            BOARD_POST_TOOL_NAME | BOARD_READ_TOOL_NAME => {
                matches!(self, Self::Member | Self::Coordinator)
            }
            _ => true,
        }
    }

    pub fn is_swarm_tool(tool_name: &str) -> bool {
        matches!(
            tool_name,
            SWARM_TOOL_NAME | BOARD_POST_TOOL_NAME | BOARD_READ_TOOL_NAME
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum SwarmStatus {
    PendingConfirmation,
    Active,
    Completed,
    Cancelled,
    Failed,
}

impl SwarmStatus {
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Cancelled | Self::Failed)
    }

    pub const fn is_active_or_pending(self) -> bool {
        matches!(self, Self::PendingConfirmation | Self::Active)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum SwarmMemberRole {
    Worker,
    Verifier,
    Integrator,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum SwarmWorkspaceMode {
    Inherit,
    Worktree,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum SwarmMemberActivityState {
    Working,
    Waiting,
    PausedApproval,
    PausedQuota,
    PausedAuth,
    Removed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum SwarmBoardPostKind {
    Brief,
    Update,
    Question,
    Handoff,
    Review,
    Landing,
    Monitor,
    Summary,
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum SwarmBoardPostOutcome {
    Done,
    Approved,
    ChangesRequested,
    Blocked,
    Stalled,
    Failed,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct SwarmBudget {
    #[serde(default)]
    #[ts(type = "number | null", optional = nullable)]
    pub max_total_tokens: Option<u64>,
    #[serde(default)]
    #[ts(type = "number | null", optional = nullable)]
    pub max_duration_seconds: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct SwarmPlanMemberSpec {
    pub name: String,
    pub role: SwarmMemberRole,
    pub workspace_mode: SwarmWorkspaceMode,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub model_selection: Option<ModelSelection>,
    #[serde(default)]
    pub owned_paths: Vec<String>,
    #[serde(default)]
    pub exclusions: Vec<String>,
    #[serde(default)]
    pub responsibility: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct SwarmPlanPreview {
    pub objective: String,
    #[serde(default)]
    pub success_criteria: Vec<String>,
    #[serde(default)]
    pub members: Vec<SwarmPlanMemberSpec>,
    pub max_concurrency: u32,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub budget: Option<SwarmBudget>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub cost_warning: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub rationale: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct SwarmLandingEvidence {
    pub author_member: String,
    pub source_rev: String,
    pub target_rev: String,
    pub files_changed: u32,
    pub insertions: u32,
    pub deletions: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct SwarmCheckEvidence {
    pub command: String,
    pub passed: bool,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub summary: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct SwarmEvidence {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub landing: Option<SwarmLandingEvidence>,
    #[serde(default)]
    pub checks: Vec<SwarmCheckEvidence>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub commit_rev: Option<String>,
    #[serde(default)]
    pub touched_paths: Vec<String>,
    #[serde(default)]
    pub skipped_checks: Vec<String>,
    #[serde(default)]
    pub open_blockers: Vec<String>,
    #[serde(default)]
    #[ts(type = "number | null", optional = nullable)]
    pub total_tokens: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct SwarmSummary {
    pub swarm_id: String,
    pub coordinator_session_id: String,
    pub title: String,
    pub objective: String,
    pub status: SwarmStatus,
    pub plan_confirmed: bool,
    pub plan_preview: Option<SwarmPlanPreview>,
    pub max_concurrency: u32,
    pub budget: Option<SwarmBudget>,
    #[ts(type = "number")]
    pub latest_seq: u64,
    #[ts(type = "number")]
    pub coordinator_last_read_seq: u64,
    #[ts(type = "number | null")]
    pub last_board_at: Option<i64>,
    #[ts(type = "number")]
    pub created_at: i64,
    #[ts(type = "number | null")]
    pub closed_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct SwarmMemberInfo {
    pub swarm_id: String,
    pub member_name: String,
    pub session_id: String,
    pub agent_path: AgentPath,
    pub role: SwarmMemberRole,
    pub workspace_mode: SwarmWorkspaceMode,
    pub worktree_checkout_root: Option<String>,
    pub worktree_base_rev: Option<String>,
    pub landed_rev: Option<String>,
    pub owned_paths: Vec<String>,
    pub exclusions: Vec<String>,
    pub activity_state: SwarmMemberActivityState,
    pub pause_reason: Option<String>,
    pub pending_turn_id: Option<String>,
    pub pending_action_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub model_selection: Option<ModelSelection>,
    #[ts(type = "number")]
    pub last_read_seq: u64,
    #[ts(type = "number")]
    pub last_post_seq: u64,
    #[ts(type = "number")]
    pub created_at: i64,
    #[ts(type = "number | null")]
    pub removed_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct SwarmBoardPost {
    pub swarm_id: String,
    #[ts(type = "number")]
    pub seq: u64,
    pub sender: String,
    pub recipients: Vec<String>,
    pub kind: SwarmBoardPostKind,
    pub outcome: Option<SwarmBoardPostOutcome>,
    #[ts(type = "number | null")]
    pub reply_to_seq: Option<u64>,
    pub body: String,
    pub evidence: Option<SwarmEvidence>,
    #[ts(type = "number")]
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct SwarmCardNotice {
    pub swarm_id: String,
    pub title: String,
    pub objective: String,
    pub status: SwarmStatus,
    pub plan_confirmed: bool,
    pub member_count: u32,
    pub working_count: u32,
    pub waiting_count: u32,
    pub paused_approval_count: u32,
    #[ts(type = "number")]
    pub latest_seq: u64,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub summary: Option<String>,
}
