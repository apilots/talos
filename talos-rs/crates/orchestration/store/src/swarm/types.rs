//! Domain records, store command parameters, and SQLite row mappers for Swarms.

use std::str::FromStr;

use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_storage::Row;
use talos_types::{
    AgentPath, ModelSelection, SwarmBoardPost, SwarmBoardPostKind, SwarmBoardPostOutcome,
    SwarmBudget, SwarmEvidence, SwarmMemberActivityState, SwarmMemberInfo, SwarmMemberRole,
    SwarmPlanPreview, SwarmStatus, SwarmSummary, SwarmWorkspaceMode,
};

use crate::sqlite_helpers::{non_negative_i64_as, sqlite_str_enum, StorageRowExt};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwarmRecord {
    pub swarm_id: String,
    pub user_id: String,
    pub coordinator_session_id: String,
    pub client_request_id: String,
    pub title: String,
    pub objective: String,
    pub plan_preview: Option<SwarmPlanPreview>,
    pub plan_confirmed: bool,
    pub status: SwarmStatus,
    pub max_concurrency: u32,
    pub budget: Option<SwarmBudget>,
    pub latest_seq: u64,
    pub coordinator_last_read_seq: u64,
    pub coordinator_wakeup_pending: bool,
    pub coordinator_token_baseline: u32,
    pub cancel_reason: Option<String>,
    pub last_board_at: Option<i64>,
    pub stall_notified_seq: Option<u64>,
    pub created_at: i64,
    pub closed_at: Option<i64>,
}

impl SwarmRecord {
    pub fn to_summary(&self) -> SwarmSummary {
        SwarmSummary {
            swarm_id: self.swarm_id.clone(),
            coordinator_session_id: self.coordinator_session_id.clone(),
            title: self.title.clone(),
            objective: self.objective.clone(),
            status: self.status,
            plan_confirmed: self.plan_confirmed,
            plan_preview: self.plan_preview.clone(),
            max_concurrency: self.max_concurrency,
            budget: self.budget.clone(),
            latest_seq: self.latest_seq,
            coordinator_last_read_seq: self.coordinator_last_read_seq,
            last_board_at: self.last_board_at,
            created_at: self.created_at,
            closed_at: self.closed_at,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CreateSwarmParams {
    pub swarm_id: String,
    pub user_id: String,
    pub coordinator_session_id: String,
    pub client_request_id: String,
    pub title: String,
    pub objective: String,
    pub max_concurrency: u32,
    pub budget: Option<SwarmBudget>,
    pub coordinator_token_baseline: u32,
    pub created_at: i64,
}

#[derive(Debug, Clone)]
pub struct ReopenSwarmParams {
    pub swarm_id: String,
    pub title: Option<String>,
    pub objective: String,
    pub max_concurrency: Option<u32>,
    pub budget: Option<SwarmBudget>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateSwarmResult {
    pub swarm: SwarmRecord,
    pub created: bool,
}

#[derive(Debug, Clone)]
pub struct AddMemberParams {
    pub swarm_id: String,
    pub member_name: String,
    pub session_id: String,
    pub agent_path: AgentPath,
    pub role: SwarmMemberRole,
    pub workspace_mode: SwarmWorkspaceMode,
    pub worktree_checkout_root: Option<String>,
    pub worktree_base_rev: Option<String>,
    pub owned_paths: Vec<String>,
    pub exclusions: Vec<String>,
    pub activity_state: SwarmMemberActivityState,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwarmMemberRecord {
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
    pub last_read_seq: u64,
    pub last_post_seq: u64,
    pub created_at: i64,
    pub removed_at: Option<i64>,
}

impl SwarmMemberRecord {
    pub fn to_info(&self, model_selection: Option<ModelSelection>) -> SwarmMemberInfo {
        SwarmMemberInfo {
            swarm_id: self.swarm_id.clone(),
            member_name: self.member_name.clone(),
            session_id: self.session_id.clone(),
            agent_path: self.agent_path.clone(),
            role: self.role,
            workspace_mode: self.workspace_mode,
            worktree_checkout_root: self.worktree_checkout_root.clone(),
            worktree_base_rev: self.worktree_base_rev.clone(),
            landed_rev: self.landed_rev.clone(),
            owned_paths: self.owned_paths.clone(),
            exclusions: self.exclusions.clone(),
            activity_state: self.activity_state,
            pause_reason: self.pause_reason.clone(),
            pending_turn_id: self.pending_turn_id.clone(),
            pending_action_id: self.pending_action_id.clone(),
            model_selection,
            last_read_seq: self.last_read_seq,
            last_post_seq: self.last_post_seq,
            created_at: self.created_at,
            removed_at: self.removed_at,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AppendBoardPostParams {
    pub swarm_id: String,
    pub sender: String,
    pub recipients: Vec<String>,
    pub kind: SwarmBoardPostKind,
    pub outcome: Option<SwarmBoardPostOutcome>,
    pub reply_to_seq: Option<u64>,
    pub body: String,
    pub evidence: Option<SwarmEvidence>,
    pub created_at: i64,
    pub wake_coordinator: bool,
}

#[derive(Debug, Clone)]
pub struct BoardListQuery {
    pub swarm_id: String,
    pub after_seq: Option<u64>,
    pub before_seq: Option<u64>,
    pub limit: u32,
    pub sender: Option<String>,
    pub recipient: Option<String>,
}

#[derive(Debug, Clone)]
pub struct MemberStateUpdate {
    pub swarm_id: String,
    pub member_name: String,
    pub activity_state: SwarmMemberActivityState,
    pub pause_reason: Option<String>,
    pub pending_turn_id: Option<String>,
    pub pending_action_id: Option<String>,
    pub removed_at: Option<i64>,
}

sqlite_str_enum!(pub(super) swarm_status_str, parse_swarm_status, SwarmStatus, "Stored swarm status is invalid.", {
    "pending_confirmation" => SwarmStatus::PendingConfirmation,
    "active" => SwarmStatus::Active,
    "completed" => SwarmStatus::Completed,
    "cancelled" => SwarmStatus::Cancelled,
    "failed" => SwarmStatus::Failed,
});
sqlite_str_enum!(pub(super) role_str, parse_role, SwarmMemberRole, "Stored member role is invalid.", {
    "worker" => SwarmMemberRole::Worker,
    "verifier" => SwarmMemberRole::Verifier,
    "integrator" => SwarmMemberRole::Integrator,
});
sqlite_str_enum!(pub(super) workspace_mode_str, parse_workspace_mode, SwarmWorkspaceMode, "Stored workspace mode is invalid.", {
    "inherit" => SwarmWorkspaceMode::Inherit,
    "worktree" => SwarmWorkspaceMode::Worktree,
});
sqlite_str_enum!(pub(super) activity_state_str, parse_activity_state, SwarmMemberActivityState, "Stored activity state is invalid.", {
    "working" => SwarmMemberActivityState::Working,
    "waiting" => SwarmMemberActivityState::Waiting,
    "paused_approval" => SwarmMemberActivityState::PausedApproval,
    "paused_quota" => SwarmMemberActivityState::PausedQuota,
    "paused_auth" => SwarmMemberActivityState::PausedAuth,
    "removed" => SwarmMemberActivityState::Removed,
});
sqlite_str_enum!(pub(super) post_kind_str, parse_post_kind, SwarmBoardPostKind, "Stored post kind is invalid.", {
    "brief" => SwarmBoardPostKind::Brief,
    "update" => SwarmBoardPostKind::Update,
    "question" => SwarmBoardPostKind::Question,
    "handoff" => SwarmBoardPostKind::Handoff,
    "review" => SwarmBoardPostKind::Review,
    "landing" => SwarmBoardPostKind::Landing,
    "monitor" => SwarmBoardPostKind::Monitor,
    "summary" => SwarmBoardPostKind::Summary,
    "cancel" => SwarmBoardPostKind::Cancel,
});
sqlite_str_enum!(pub(super) post_outcome_str, parse_post_outcome, SwarmBoardPostOutcome, "Stored post outcome is invalid.", {
    "done" => SwarmBoardPostOutcome::Done,
    "approved" => SwarmBoardPostOutcome::Approved,
    "changes_requested" => SwarmBoardPostOutcome::ChangesRequested,
    "blocked" => SwarmBoardPostOutcome::Blocked,
    "stalled" => SwarmBoardPostOutcome::Stalled,
    "failed" => SwarmBoardPostOutcome::Failed,
});

pub(super) fn require_changed(changed: u64, message: &'static str) -> TalosResult<()> {
    if changed == 0 {
        Err(not_found(message))
    } else {
        Ok(())
    }
}

pub(super) fn not_found(message: &'static str) -> TalosError {
    TalosError::new(ErrorCode::ResourceNotFound, message)
}

pub(super) fn conflict(message: &'static str) -> TalosError {
    TalosError::new(ErrorCode::Conflict, message)
}

const MISSING_COL: &str = "Required swarm column is missing.";
const MISSING_TS: &str = "Required swarm timestamp is missing.";

pub(super) fn parse_swarm_row(row: &Row) -> TalosResult<SwarmRecord> {
    Ok(SwarmRecord {
        swarm_id: row.req_non_empty("swarm_id", MISSING_COL)?,
        user_id: row.req_non_empty("user_id", MISSING_COL)?,
        coordinator_session_id: row.req_non_empty("coordinator_session_id", MISSING_COL)?,
        client_request_id: row.req_non_empty("client_request_id", MISSING_COL)?,
        title: row.req_str("title", MISSING_COL)?,
        objective: row.req_str("objective", MISSING_COL)?,
        plan_preview: row.opt_json_col("plan_preview_json", "swarm plan preview")?,
        plan_confirmed: row.bool_col("plan_confirmed"),
        status: parse_swarm_status(&row.req_str("status", MISSING_COL)?)?,
        max_concurrency: non_negative_i64_as::<u32>(row, "max_concurrency").max(1),
        budget: row.opt_json_col("budget_json", "swarm budget")?,
        latest_seq: non_negative_i64_as(row, "latest_seq"),
        coordinator_last_read_seq: non_negative_i64_as(row, "coordinator_last_read_seq"),
        coordinator_wakeup_pending: row.bool_col("coordinator_wakeup_pending"),
        coordinator_token_baseline: non_negative_i64_as(row, "coordinator_token_baseline"),
        cancel_reason: row.get_string("cancel_reason"),
        last_board_at: row.get_i64("last_board_at"),
        stall_notified_seq: row
            .get_i64("stall_notified_seq")
            .and_then(|v| u64::try_from(v).ok()),
        created_at: row.req_i64("created_at", MISSING_TS)?,
        closed_at: row.get_i64("closed_at"),
    })
}

pub(super) fn parse_member_row(row: &Row) -> TalosResult<SwarmMemberRecord> {
    Ok(SwarmMemberRecord {
        swarm_id: row.req_non_empty("swarm_id", MISSING_COL)?,
        member_name: row.req_non_empty("member_name", MISSING_COL)?,
        session_id: row.req_non_empty("session_id", MISSING_COL)?,
        agent_path: AgentPath::from_str(&row.req_non_empty("agent_path", MISSING_COL)?)?,
        role: parse_role(&row.req_str("role", MISSING_COL)?)?,
        workspace_mode: parse_workspace_mode(&row.req_str("workspace_mode", MISSING_COL)?)?,
        worktree_checkout_root: row.get_string("worktree_checkout_root"),
        worktree_base_rev: row.get_string("worktree_base_rev"),
        landed_rev: row.get_string("landed_rev"),
        owned_paths: row.json_col("owned_paths_json", "owned_paths")?,
        exclusions: row.json_col("exclusions_json", "exclusions")?,
        activity_state: parse_activity_state(&row.req_str("activity_state", MISSING_COL)?)?,
        pause_reason: row.get_string("pause_reason"),
        pending_turn_id: row.get_string("pending_turn_id"),
        pending_action_id: row.get_string("pending_action_id"),
        last_read_seq: non_negative_i64_as(row, "last_read_seq"),
        last_post_seq: non_negative_i64_as(row, "last_post_seq"),
        created_at: row.req_i64("created_at", MISSING_TS)?,
        removed_at: row.get_i64("removed_at"),
    })
}

pub(super) fn parse_board_post_row(row: &Row) -> TalosResult<SwarmBoardPost> {
    Ok(SwarmBoardPost {
        swarm_id: row.req_non_empty("swarm_id", MISSING_COL)?,
        seq: row.req_u64("seq", "Stored board seq must be non-negative.")?,
        sender: row.req_non_empty("sender", MISSING_COL)?,
        recipients: row.json_col("recipients_json", "recipients")?,
        kind: parse_post_kind(&row.req_str("kind", MISSING_COL)?)?,
        outcome: row
            .get_string("outcome")
            .as_deref()
            .map(parse_post_outcome)
            .transpose()?,
        reply_to_seq: row
            .get_i64("reply_to_seq")
            .and_then(|v| u64::try_from(v).ok()),
        body: row.req_str("body", MISSING_COL)?,
        evidence: row.opt_json_col("evidence_json", "swarm board evidence")?,
        created_at: row.req_i64("created_at", MISSING_TS)?,
    })
}
