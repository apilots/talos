//! Declarative Swarm role templates and pure addressing/path validation helpers.

use std::collections::BTreeSet;

use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{
    AgentPath, SwarmBoardPostKind, SwarmBoardPostOutcome, SwarmMemberRole, SwarmWorkspaceMode,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoleCardinality {
    Single,
    Multiple,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwarmRoleTemplate {
    pub role: SwarmMemberRole,
    pub role_tag: &'static str,
    pub cardinality: RoleCardinality,
    pub default_workspace_mode: SwarmWorkspaceMode,
    pub can_land: bool,
    pub role_prompt: &'static str,
}

const WORKER_TEMPLATE: SwarmRoleTemplate = SwarmRoleTemplate {
    role: SwarmMemberRole::Worker,
    role_tag: "worker",
    cardinality: RoleCardinality::Multiple,
    default_workspace_mode: SwarmWorkspaceMode::Worktree,
    can_land: false,
    role_prompt: "You are a Swarm Worker. Modify only your owned paths and strictly respect exclusions. Commit your work cleanly when using an isolated worktree, report blockers/handoffs via `board_post` (`@verifier` or `@coordinator`) with concrete check evidence, read missed context via `board_read`, and end your turn to sleep at 0 tokens instead of polling.",
};

const VERIFIER_TEMPLATE: SwarmRoleTemplate = SwarmRoleTemplate {
    role: SwarmMemberRole::Verifier,
    role_tag: "verifier",
    cardinality: RoleCardinality::Multiple,
    default_workspace_mode: SwarmWorkspaceMode::Inherit,
    can_land: false,
    role_prompt: "You are an independent Swarm Verifier. Verify deliverables against the Definition of Done and required checks without expanding feature scope. Post `review` results via `board_post`: use `changesRequested` tagging `@<author>` to return defects directly for repair, or `approved` tagging `@coordinator` / `@integrator` with executed check evidence.",
};

const INTEGRATOR_TEMPLATE: SwarmRoleTemplate = SwarmRoleTemplate {
    role: SwarmMemberRole::Integrator,
    role_tag: "integrator",
    cardinality: RoleCardinality::Single,
    default_workspace_mode: SwarmWorkspaceMode::Inherit,
    can_land: true,
    role_prompt: "You are the single Swarm Integrator. Land verified member worktrees cleanly, run cross-slice integration checks, and report structured integration and check evidence to `@coordinator` via `board_post`.",
};

impl SwarmRoleTemplate {
    pub const fn for_role(role: SwarmMemberRole) -> Self {
        match role {
            SwarmMemberRole::Worker => WORKER_TEMPLATE,
            SwarmMemberRole::Verifier => VERIFIER_TEMPLATE,
            SwarmMemberRole::Integrator => INTEGRATOR_TEMPLATE,
        }
    }
}

pub(super) fn lookup_member_name(raw: &str) -> String {
    raw.trim().trim_start_matches('@').to_ascii_lowercase()
}

pub(super) fn normalize_member_name(raw: &str) -> TalosResult<String> {
    let clean = lookup_member_name(raw);
    let valid_chars = clean
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_');
    let starts_alnum = clean
        .bytes()
        .next()
        .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    if clean.is_empty() || clean.len() > 32 || !valid_chars || !starts_alnum {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            format!("Invalid swarm member name '{raw}'; use 1..=32 of [a-z0-9_-]."),
        ));
    }
    if matches!(clean.as_str(), "coordinator" | "all" | "monitor") {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            format!("Swarm member name '{clean}' is reserved."),
        ));
    }
    Ok(clean)
}

pub(super) fn build_swarm_agent_path(swarm_id: &str, member_name: &str) -> TalosResult<AgentPath> {
    let short_raw = swarm_id.strip_prefix("swarm_").unwrap_or(swarm_id);
    let mut short_id: String = short_raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .take(8)
        .collect();
    if short_id.is_empty() {
        short_id.push('0');
    }
    let sanitized: String = member_name
        .chars()
        .map(|c| {
            if c.is_ascii_lowercase() || c.is_ascii_digit() {
                c
            } else {
                '_'
            }
        })
        .take(48)
        .collect();
    let segment = format!("swarm_{short_id}_{sanitized}");
    AgentPath::root().join(&segment)
}

pub(super) fn normalize_recipient_filter(raw: &str) -> String {
    let clean = lookup_member_name(raw);
    if clean.is_empty() {
        String::new()
    } else {
        format!("@{clean}")
    }
}

pub(super) fn canonical_recipients(
    raw: &[String],
    body: &str,
    kind: SwarmBoardPostKind,
    known_members: &[String],
) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for item in raw {
        let tag = normalize_recipient_filter(item);
        if !tag.is_empty() && seen.insert(tag.clone()) {
            out.push(tag);
        }
    }
    if out.is_empty() && kind != SwarmBoardPostKind::Update {
        for token in body.split_whitespace() {
            let Some(rest) = token.strip_prefix('@') else {
                continue;
            };
            let candidate: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .map(|c| c.to_ascii_lowercase())
                .collect();
            if candidate.is_empty() {
                continue;
            }
            let recognized = matches!(
                candidate.as_str(),
                "coordinator" | "all" | "worker" | "verifier" | "integrator"
            ) || known_members.iter().any(|m| m == &candidate);
            if recognized {
                let tag = format!("@{candidate}");
                if seen.insert(tag.clone()) {
                    out.push(tag);
                }
            }
        }
    }
    out
}

pub(super) fn should_wake_coordinator(
    sender: &str,
    recipients: &[String],
    outcome: Option<SwarmBoardPostOutcome>,
) -> bool {
    if sender == "coordinator" {
        return false;
    }
    let mentions_coord = recipients
        .iter()
        .any(|r| r == "@coordinator" || r == "@all");
    let mentions_peer_only = !recipients.is_empty() && !mentions_coord;
    mentions_coord
        || matches!(
            outcome,
            Some(SwarmBoardPostOutcome::Blocked | SwarmBoardPostOutcome::Failed)
        )
        || (!mentions_peer_only
            && matches!(
                outcome,
                Some(
                    SwarmBoardPostOutcome::Done
                        | SwarmBoardPostOutcome::Approved
                        | SwarmBoardPostOutcome::ChangesRequested
                        | SwarmBoardPostOutcome::Stalled
                )
            ))
}

fn normalize_owned_path(path: &str) -> String {
    let trimmed = path.trim().trim_start_matches("./").trim_matches('/');
    if trimmed.is_empty() {
        ".".to_owned()
    } else {
        trimmed.to_owned()
    }
}

pub(super) fn paths_overlap(left: &[String], right: &[String]) -> bool {
    if left.is_empty() || right.is_empty() {
        return false;
    }
    for l in left.iter().map(|p| normalize_owned_path(p)) {
        for r in right.iter().map(|p| normalize_owned_path(p)) {
            if l == "."
                || r == "."
                || l == r
                || l.starts_with(&format!("{r}/"))
                || r.starts_with(&format!("{l}/"))
            {
                return true;
            }
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
pub(super) fn format_initial_brief(
    member_names: &[String],
    template: SwarmRoleTemplate,
    workspace_mode: SwarmWorkspaceMode,
    owned_paths: &[String],
    exclusions: &[String],
    dependencies: &[String],
    dod: &[String],
    checks: &[String],
    brief: &str,
) -> String {
    let mut lines = vec![format!(
        "Assignment for {} (role: {}, workspace: {:?})",
        member_names
            .iter()
            .map(|n| format!("@{n}"))
            .collect::<Vec<_>>()
            .join(", "),
        template.role_tag,
        workspace_mode
    )];
    if !owned_paths.is_empty() {
        lines.push(format!("Owned paths: {}", owned_paths.join(", ")));
    }
    if !exclusions.is_empty() {
        lines.push(format!("Exclusions: {}", exclusions.join(", ")));
    }
    if !dependencies.is_empty() {
        lines.push(format!("Dependencies: {}", dependencies.join(", ")));
    }
    if !dod.is_empty() {
        lines.push(format!("Definition of Done: {}", dod.join("; ")));
    }
    if !checks.is_empty() {
        lines.push(format!("Required checks: {}", checks.join("; ")));
    }
    lines.push(String::new());
    lines.push(brief.trim().to_owned());
    lines.join("\n")
}
