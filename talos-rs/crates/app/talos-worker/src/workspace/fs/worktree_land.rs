//! Safe Swarm worktree landing, diff statistics, and land-before-remove checks.
use super::{git, linked_checkout};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use talos_agent_store::WorkerExecutionStore;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{
    SessionTreeIdentity, SessionWorktreeBinding, WorktreeCommand, WorktreeLandResult,
    WorktreeRequest,
};
use tokio::process::Command;

/// Ensure Swarm `Land` or `Remove` does not conflict with active turns on target or member checkouts.
pub(super) async fn authorize_land_or_remove(
    store: &WorkerExecutionStore,
    user: &str,
    request: &WorktreeRequest,
) -> TalosResult<()> {
    let (member_checkout, target_checkout, exempt_target) = match &request.command {
        WorktreeCommand::Land { checkout, .. } => {
            let binding = store.worktree_binding(user, &request.session_id).await?;
            let dir = binding
                .map(|b| b.checkout_root)
                .or_else(|| request.directory.clone());
            let target = match dir {
                Some(path) => Some(canonical_or_self(&path).await),
                None => None,
            };
            (
                checkout.as_path(),
                target,
                Some(request.session_id.as_str()),
            )
        }
        WorktreeCommand::Remove { checkout, .. } => (checkout.as_path(), None, None),
        _ => return Ok(()),
    };
    let member_canonical = canonical_or_self(member_checkout).await;
    let member_owner = store
        .worktree_owner(&member_canonical.to_string_lossy())
        .await?;
    for active in store.active_worktree_contexts().await? {
        if member_owner.as_deref() == Some(active.session.session_id.as_str()) {
            return Err(active_turn_conflict(
                "Worktree mutation cannot proceed while the member Session has an active Turn.",
            ));
        }
        let active_checkout = active_effective_checkout(store, &active).await?;
        if active_checkout.as_deref() == Some(member_canonical.as_path()) {
            return Err(active_turn_conflict(
                "Worktree mutation cannot proceed while an active Turn uses the member worktree.",
            ));
        }
        if target_checkout.as_deref().is_some_and(|target| {
            exempt_target != Some(active.session.session_id.as_str())
                && active_checkout.as_deref() == Some(target)
        }) {
            return Err(active_turn_conflict(
                "Worktree landing cannot proceed while another active Turn uses the target checkout.",
            ));
        }
    }
    Ok(())
}

fn active_turn_conflict(message: &'static str) -> TalosError {
    TalosError::new(ErrorCode::ActiveTurnRunning, message)
}

/// Verify removal ownership under the same user scope.
pub(super) async fn ensure_removable(
    store: &WorkerExecutionStore,
    user: &str,
    request_session_id: &str,
    owner: Option<&str>,
    allow_owned_by_swarm: bool,
) -> TalosResult<()> {
    let Some(owner) = owner else {
        return Ok(());
    };
    store.worktree_binding(user, owner).await?;
    if owner != request_session_id && !allow_owned_by_swarm {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "Another Session already owns this worktree.",
        ));
    }
    Ok(())
}

async fn active_effective_checkout(
    store: &WorkerExecutionStore,
    active: &agent_protocol::AgentContext,
) -> TalosResult<Option<PathBuf>> {
    let user = &active.session.workspace.user_id;
    if let Some(binding) = store
        .worktree_binding(user, &active.session.session_id)
        .await?
    {
        return Ok(Some(canonical_or_self(&binding.checkout_root).await));
    }
    if let SessionTreeIdentity::Subagent {
        tree_root_session_id,
        ..
    } = &active.tree_identity
    {
        if let Some(binding) = store.worktree_binding(user, tree_root_session_id).await? {
            return Ok(Some(canonical_or_self(&binding.checkout_root).await));
        }
    }
    Ok(match &active.working_directory {
        Some(path) => Some(canonical_or_self(path).await),
        None => None,
    })
}

async fn canonical_or_self(path: &Path) -> PathBuf {
    tokio::fs::canonicalize(path)
        .await
        .unwrap_or_else(|_| path.to_path_buf())
}

/// Merge a member worktree's committed changes into the target checkout after pre-dirty checks.
pub(super) async fn land(
    target: &SessionWorktreeBinding,
    member_checkout: &Path,
    target_branch_or_rev: Option<&str>,
) -> TalosResult<WorktreeLandResult> {
    let member = linked_checkout(member_checkout).await?;
    if member.git_common_directory != target.git_common_directory {
        return Err(TalosError::authorization_denied());
    }
    if member.checkout_root == target.checkout_root {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Cannot land a worktree checkout onto itself.",
        ));
    }

    ensure_clean_checkout(&target.checkout_root, "Target checkout").await?;
    ensure_clean_checkout(&member.checkout_root, "Member worktree").await?;

    let before_target_rev = rev_parse_commit(&target.checkout_root, "HEAD").await?;
    if let Some(target_spec) = target_branch_or_rev {
        verify_target_checkout(&target.checkout_root, &before_target_rev, target_spec).await?;
    }

    let source_rev = rev_parse_commit(&member.checkout_root, "HEAD").await?;
    if is_ancestor(&target.checkout_root, &source_rev, &before_target_rev).await? {
        return Ok(WorktreeLandResult {
            source_rev,
            target_rev: before_target_rev,
            files_changed: 0,
            insertions: 0,
            deletions: 0,
        });
    }

    merge_into_target(&target.checkout_root, &source_rev).await?;
    let after_target_rev = rev_parse_commit(&target.checkout_root, "HEAD").await?;
    let (files_changed, insertions, deletions) =
        diff_numstat(&target.checkout_root, &before_target_rev, &after_target_rev).await?;

    Ok(WorktreeLandResult {
        source_rev,
        target_rev: after_target_rev,
        files_changed,
        insertions,
        deletions,
    })
}

/// Reject removal if the member worktree has dirty files or commits not reachable from `target_rev`.
pub(super) async fn ensure_landed_before_remove(
    checkout: &Path,
    target_rev: &str,
) -> TalosResult<()> {
    validate_rev_spec(target_rev)?;
    if !checkout.exists() {
        return Ok(());
    }
    ensure_clean_checkout(checkout, "Member worktree").await?;
    let member_head = rev_parse_commit(checkout, "HEAD").await?;
    let target_commit = rev_parse_commit(checkout, target_rev).await?;
    if !is_ancestor(checkout, &member_head, &target_commit).await? {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "Member worktree has unlanded commits; land changes or pass force_discard to remove.",
        ));
    }
    Ok(())
}

async fn ensure_clean_checkout(checkout: &Path, label: &str) -> TalosResult<()> {
    let status = git(checkout, &["status", "--porcelain=v1", "-z"]).await?;
    if !status.is_empty() {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            format!("{label} has uncommitted changes."),
        ));
    }
    Ok(())
}

async fn verify_target_checkout(
    target_checkout: &Path,
    target_head: &str,
    target_spec: &str,
) -> TalosResult<()> {
    validate_rev_spec(target_spec)?;
    let requested_rev = rev_parse_commit(target_checkout, target_spec).await?;
    if requested_rev != target_head {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "Target checkout HEAD does not match the requested target branch or revision.",
        ));
    }
    let current_branch = git(target_checkout, &["branch", "--show-current"])
        .await?
        .trim()
        .to_owned();
    let requested_branch = target_spec
        .strip_prefix("refs/heads/")
        .unwrap_or(target_spec);
    let full_branch_ref = format!("refs/heads/{requested_branch}");
    if git_exit_ok(
        target_checkout,
        &["show-ref", "--verify", "--quiet", &full_branch_ref],
    )
    .await?
        && current_branch != requested_branch
    {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "Target checkout is on a different branch than the requested target branch.",
        ));
    }
    Ok(())
}

fn validate_rev_spec(spec: &str) -> TalosResult<()> {
    if spec.trim().is_empty() || spec.starts_with('-') {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Invalid Git target branch or revision.",
        ));
    }
    Ok(())
}

async fn rev_parse_commit(directory: &Path, spec: &str) -> TalosResult<String> {
    validate_rev_spec(spec)?;
    let revision = format!("{spec}^{{commit}}");
    git(
        directory,
        &["rev-parse", "--verify", "--end-of-options", &revision],
    )
    .await
    .map(|rev| rev.trim().to_owned())
}

async fn is_ancestor(directory: &Path, ancestor: &str, descendant: &str) -> TalosResult<bool> {
    git_exit_ok(
        directory,
        &["merge-base", "--is-ancestor", ancestor, descendant],
    )
    .await
}

async fn merge_into_target(directory: &Path, source_rev: &str) -> TalosResult<()> {
    let has_name = git_exit_ok(directory, &["config", "--get", "user.name"]).await?;
    let has_email = git_exit_ok(directory, &["config", "--get", "user.email"]).await?;
    let mut args = Vec::new();
    if !has_name {
        args.extend(["-c", "user.name=Talos"]);
    }
    if !has_email {
        args.extend(["-c", "user.email=talos@local"]);
    }
    args.extend([
        "-c",
        "commit.gpgsign=false",
        "-c",
        "core.hooksPath=/dev/null",
        "merge",
        "--no-edit",
        "--",
        source_rev,
    ]);
    let output = run_git_output(directory, &args).await?;
    if !output.status.success() {
        let _ = git(directory, &["merge", "--abort"]).await;
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "Could not land worktree changes cleanly due to merge conflicts.",
        )
        .context(format!(
            "git merge failed with {}: {}",
            output.status,
            stderr.trim()
        )));
    }
    Ok(())
}

async fn diff_numstat(directory: &Path, before: &str, after: &str) -> TalosResult<(u32, u32, u32)> {
    let raw = git(directory, &["diff", "--numstat", before, after]).await?;
    let (mut files_changed, mut insertions, mut deletions) = (0u32, 0u32, 0u32);
    for line in raw.lines().filter(|line| !line.is_empty()) {
        files_changed = files_changed.saturating_add(1);
        let mut parts = line.split('\t');
        let parse_col = |val: Option<&str>| val.and_then(|v| v.parse::<u32>().ok()).unwrap_or(0);
        insertions = insertions.saturating_add(parse_col(parts.next()));
        deletions = deletions.saturating_add(parse_col(parts.next()));
    }
    Ok((files_changed, insertions, deletions))
}

async fn git_exit_ok(directory: &Path, arguments: &[&str]) -> TalosResult<bool> {
    let output = run_git_output(directory, arguments).await?;
    match output.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Could not inspect Git repository state on the execution Worker.",
        )
        .context(format!("git {:?} exited with {}", arguments, output.status))),
    }
}

async fn run_git_output(directory: &Path, arguments: &[&str]) -> TalosResult<std::process::Output> {
    let mut command = Command::new("git");
    command
        .current_dir(directory)
        .env_remove("GIT_DIR")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .args(arguments);
    tokio::time::timeout(Duration::from_secs(30), command.output())
        .await
        .map_err(|_| TalosError::new(ErrorCode::Timeout, "The Git worktree operation timed out."))?
        .map_err(|error| {
            TalosError::internal_with_source("Run Git on the execution Worker.", error)
        })
}
