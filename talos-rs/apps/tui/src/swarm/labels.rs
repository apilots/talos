//! Human-readable display labels for Swarm domain enums and model selections.

use talos_sdk::{
    ModelSelection, SwarmBoardPostKind, SwarmBoardPostOutcome, SwarmMemberActivityState,
    SwarmMemberRole, SwarmStatus, SwarmWorkspaceMode,
};

pub(crate) fn status_label(status: SwarmStatus) -> &'static str {
    match status {
        SwarmStatus::PendingConfirmation => "PendingConfirmation",
        SwarmStatus::Active => "Active",
        SwarmStatus::Completed => "Completed",
        SwarmStatus::Cancelled => "Cancelled",
        SwarmStatus::Failed => "Failed",
    }
}

pub(crate) fn role_label(role: SwarmMemberRole) -> &'static str {
    match role {
        SwarmMemberRole::Worker => "worker",
        SwarmMemberRole::Verifier => "verifier",
        SwarmMemberRole::Integrator => "integrator",
    }
}

pub(crate) fn workspace_label(mode: SwarmWorkspaceMode) -> &'static str {
    match mode {
        SwarmWorkspaceMode::Inherit => "inherit",
        SwarmWorkspaceMode::Worktree => "worktree",
    }
}

pub(crate) fn state_label(state: SwarmMemberActivityState) -> &'static str {
    match state {
        SwarmMemberActivityState::Working => "working",
        SwarmMemberActivityState::Waiting => "waiting",
        SwarmMemberActivityState::PausedApproval => "paused_approval",
        SwarmMemberActivityState::PausedQuota => "paused_quota",
        SwarmMemberActivityState::PausedAuth => "paused_auth",
        SwarmMemberActivityState::Removed => "removed",
    }
}

pub(crate) fn kind_label(kind: SwarmBoardPostKind) -> &'static str {
    match kind {
        SwarmBoardPostKind::Brief => "brief",
        SwarmBoardPostKind::Update => "update",
        SwarmBoardPostKind::Question => "question",
        SwarmBoardPostKind::Handoff => "handoff",
        SwarmBoardPostKind::Review => "review",
        SwarmBoardPostKind::Landing => "landing",
        SwarmBoardPostKind::Monitor => "monitor",
        SwarmBoardPostKind::Summary => "summary",
        SwarmBoardPostKind::Cancel => "cancel",
    }
}

pub(crate) fn outcome_label(outcome: SwarmBoardPostOutcome) -> &'static str {
    match outcome {
        SwarmBoardPostOutcome::Done => "done",
        SwarmBoardPostOutcome::Approved => "approved",
        SwarmBoardPostOutcome::ChangesRequested => "changes_requested",
        SwarmBoardPostOutcome::Blocked => "blocked",
        SwarmBoardPostOutcome::Stalled => "stalled",
        SwarmBoardPostOutcome::Failed => "failed",
    }
}

pub(crate) fn model_label(selection: Option<&ModelSelection>) -> String {
    selection.map_or_else(
        || "default".to_string(),
        |sel| format!("{}/{}", sel.model_ref.provider, sel.model_ref.id),
    )
}
