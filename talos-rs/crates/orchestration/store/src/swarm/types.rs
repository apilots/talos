//! Domain records, store command parameters, and SQLite row mappers for Swarms.

use std::str::FromStr;

use serde::de::DeserializeOwned;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_storage::Row;
use talos_types::{
    AgentPath, ModelSelection, SwarmBoardPost, SwarmBoardPostKind, SwarmBoardPostOutcome,
    SwarmBudget, SwarmEvidence, SwarmMemberActivityState, SwarmMemberInfo, SwarmMemberRole,
    SwarmPlanPreview, SwarmStatus, SwarmSummary, SwarmWorkspaceMode,
};

use crate::sqlite_helpers::{
    decode_json, encode_json, non_negative_i64_as, required_i64, required_non_empty_string,
    required_string,
};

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

macro_rules! sql_enum {
    ($to_str:ident, $from_str:ident, $ty:ty, $label:expr, { $($lit:expr => $var:path),+ $(,)? }) => {
        pub(super) fn $to_str(value: $ty) -> &'static str { match value { $($var => $lit),+ } }
        fn $from_str(raw: &str) -> TalosResult<$ty> {
            match raw {
                $($lit => Ok($var),)+
                other => Err(TalosError::internal(concat!("Stored ", $label, " is invalid.")).context(other)),
            }
        }
    };
}

sql_enum!(swarm_status_str, parse_swarm_status, SwarmStatus, "swarm status", {
    "pending_confirmation" => SwarmStatus::PendingConfirmation, "active" => SwarmStatus::Active,
    "completed" => SwarmStatus::Completed, "cancelled" => SwarmStatus::Cancelled, "failed" => SwarmStatus::Failed,
});
sql_enum!(role_str, parse_role, SwarmMemberRole, "member role", {
    "worker" => SwarmMemberRole::Worker, "verifier" => SwarmMemberRole::Verifier, "integrator" => SwarmMemberRole::Integrator,
});
sql_enum!(workspace_mode_str, parse_workspace_mode, SwarmWorkspaceMode, "workspace mode", {
    "inherit" => SwarmWorkspaceMode::Inherit, "worktree" => SwarmWorkspaceMode::Worktree,
});
sql_enum!(activity_state_str, parse_activity_state, SwarmMemberActivityState, "activity state", {
    "working" => SwarmMemberActivityState::Working, "waiting" => SwarmMemberActivityState::Waiting,
    "paused_approval" => SwarmMemberActivityState::PausedApproval, "paused_quota" => SwarmMemberActivityState::PausedQuota,
    "paused_auth" => SwarmMemberActivityState::PausedAuth, "removed" => SwarmMemberActivityState::Removed,
});
sql_enum!(post_kind_str, parse_post_kind, SwarmBoardPostKind, "post kind", {
    "brief" => SwarmBoardPostKind::Brief, "update" => SwarmBoardPostKind::Update,
    "question" => SwarmBoardPostKind::Question, "handoff" => SwarmBoardPostKind::Handoff,
    "review" => SwarmBoardPostKind::Review, "landing" => SwarmBoardPostKind::Landing,
    "monitor" => SwarmBoardPostKind::Monitor, "summary" => SwarmBoardPostKind::Summary,
    "cancel" => SwarmBoardPostKind::Cancel,
});
sql_enum!(post_outcome_str, parse_post_outcome, SwarmBoardPostOutcome, "post outcome", {
    "done" => SwarmBoardPostOutcome::Done, "approved" => SwarmBoardPostOutcome::Approved,
    "changes_requested" => SwarmBoardPostOutcome::ChangesRequested, "blocked" => SwarmBoardPostOutcome::Blocked,
    "stalled" => SwarmBoardPostOutcome::Stalled, "failed" => SwarmBoardPostOutcome::Failed,
});

fn req_str(row: &Row, col: &str, ctx: &str) -> TalosResult<String> {
    required_string(row, col, "Required swarm column is missing.", ctx)
}
fn req_ne(row: &Row, col: &str, ctx: &str) -> TalosResult<String> {
    required_non_empty_string(row, col, "Required swarm column is missing.", ctx)
}
fn req_i64(row: &Row, col: &str, ctx: &str) -> TalosResult<i64> {
    required_i64(row, col, "Required swarm timestamp is missing.", ctx)
}
fn decode_opt_json<T: DeserializeOwned>(
    row: &Row,
    col: &str,
    label: &str,
) -> TalosResult<Option<T>> {
    row.get_string(col)
        .map(|r| decode_json(&r, label))
        .transpose()
}
pub(super) fn encode_opt_json<T: serde::Serialize + ?Sized>(
    value: Option<&T>,
    label: &str,
) -> TalosResult<String> {
    Ok(value
        .map(|v| encode_json(v, label))
        .transpose()?
        .unwrap_or_default())
}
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

pub(super) fn parse_swarm_row(row: &Row) -> TalosResult<SwarmRecord> {
    Ok(SwarmRecord {
        swarm_id: req_ne(row, "swarm_id", "swarms")?,
        user_id: req_ne(row, "user_id", "swarms")?,
        coordinator_session_id: req_ne(row, "coordinator_session_id", "swarms")?,
        client_request_id: req_ne(row, "client_request_id", "swarms")?,
        title: req_str(row, "title", "swarms")?,
        objective: req_str(row, "objective", "swarms")?,
        plan_preview: decode_opt_json(row, "plan_preview_json", "swarm plan preview")?,
        plan_confirmed: row.get_i64("plan_confirmed").unwrap_or_default() != 0,
        status: parse_swarm_status(&req_str(row, "status", "swarms")?)?,
        max_concurrency: non_negative_i64_as::<u32>(row, "max_concurrency").max(1),
        budget: decode_opt_json(row, "budget_json", "swarm budget")?,
        latest_seq: non_negative_i64_as(row, "latest_seq"),
        coordinator_last_read_seq: non_negative_i64_as(row, "coordinator_last_read_seq"),
        coordinator_wakeup_pending: row
            .get_i64("coordinator_wakeup_pending")
            .unwrap_or_default()
            != 0,
        last_board_at: row.get_i64("last_board_at"),
        stall_notified_seq: row
            .get_i64("stall_notified_seq")
            .and_then(|v| u64::try_from(v).ok()),
        created_at: req_i64(row, "created_at", "swarms")?,
        closed_at: row.get_i64("closed_at"),
    })
}

pub(super) fn parse_member_row(row: &Row) -> TalosResult<SwarmMemberRecord> {
    Ok(SwarmMemberRecord {
        swarm_id: req_ne(row, "swarm_id", "swarm_members")?,
        member_name: req_ne(row, "member_name", "swarm_members")?,
        session_id: req_ne(row, "session_id", "swarm_members")?,
        agent_path: AgentPath::from_str(&req_ne(row, "agent_path", "swarm_members")?)?,
        role: parse_role(&req_str(row, "role", "swarm_members")?)?,
        workspace_mode: parse_workspace_mode(&req_str(row, "workspace_mode", "swarm_members")?)?,
        worktree_checkout_root: row.get_string("worktree_checkout_root"),
        worktree_base_rev: row.get_string("worktree_base_rev"),
        landed_rev: row.get_string("landed_rev"),
        owned_paths: decode_json(
            &req_str(row, "owned_paths_json", "swarm_members")?,
            "owned_paths",
        )?,
        exclusions: decode_json(
            &req_str(row, "exclusions_json", "swarm_members")?,
            "exclusions",
        )?,
        activity_state: parse_activity_state(&req_str(row, "activity_state", "swarm_members")?)?,
        pause_reason: row.get_string("pause_reason"),
        pending_turn_id: row.get_string("pending_turn_id"),
        pending_action_id: row.get_string("pending_action_id"),
        last_read_seq: non_negative_i64_as(row, "last_read_seq"),
        last_post_seq: non_negative_i64_as(row, "last_post_seq"),
        created_at: req_i64(row, "created_at", "swarm_members")?,
        removed_at: row.get_i64("removed_at"),
    })
}

pub(super) fn parse_board_post_row(row: &Row) -> TalosResult<SwarmBoardPost> {
    let seq = u64::try_from(req_i64(row, "seq", "swarm_board_posts")?)
        .map_err(|_| TalosError::internal("Stored board seq must be positive."))?;
    Ok(SwarmBoardPost {
        swarm_id: req_ne(row, "swarm_id", "swarm_board_posts")?,
        seq,
        sender: req_ne(row, "sender", "swarm_board_posts")?,
        recipients: decode_json(
            &req_str(row, "recipients_json", "swarm_board_posts")?,
            "recipients",
        )?,
        kind: parse_post_kind(&req_str(row, "kind", "swarm_board_posts")?)?,
        outcome: row
            .get_string("outcome")
            .as_deref()
            .map(parse_post_outcome)
            .transpose()?,
        reply_to_seq: row
            .get_i64("reply_to_seq")
            .and_then(|v| u64::try_from(v).ok()),
        body: req_str(row, "body", "swarm_board_posts")?,
        evidence: decode_opt_json(row, "evidence_json", "swarm board evidence")?,
        created_at: req_i64(row, "created_at", "swarm_board_posts")?,
    })
}
