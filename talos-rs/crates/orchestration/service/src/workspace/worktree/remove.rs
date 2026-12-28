//! Remove the operation-pinned checkout and optionally its safely deletable branch.
use super::{git, linked_checkout};
use std::path::Path;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::WorktreeRemoval;
use talos_types::{GitWorktreeRemoval, GitWorktreeRemovalState};

pub(super) async fn remove(
    common: &Path,
    target: &WorktreeRemoval,
    delete_branch: bool,
) -> TalosResult<()> {
    if delete_branch && target.branch.is_empty() {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "This detached worktree has no branch to delete.",
        ));
    }
    let registered = git(
        common,
        &["--git-dir=.", "worktree", "list", "--porcelain", "-z"],
    )
    .await?;
    let path = target.binding.checkout_root.to_string_lossy();
    let registered = registered
        .split('\0')
        .any(|field| field.strip_prefix("worktree ") == Some(path.as_ref()));
    if let Some(approved) = &target.approval {
        if approved.state != GitWorktreeRemovalState::Approved || delete_branch {
            return Err(TalosError::authorization_denied());
        }
        if registered {
            if linked_checkout(&target.binding.checkout_root).await? != target.binding {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "The approved worktree identity changed.",
                ));
            }
            let mut current = snapshot(
                target,
                approved.operation_id.clone(),
                approved.merged_into.clone(),
                approved.expires_at,
            )
            .await?;
            current.state = GitWorktreeRemovalState::Approved;
            if current != *approved {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "The worktree or integration branch changed after confirmation.",
                ));
            }
        }
    }
    if registered {
        if target.approval.is_none()
            && target.binding.checkout_root.exists()
            && linked_checkout(&target.binding.checkout_root).await? != target.binding
        {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "The removal target changed.",
            ));
        }
        git(
            common,
            &[
                "--git-dir=.",
                "-c",
                "core.hooksPath=/dev/null",
                "worktree",
                "remove",
                "--",
                path.as_ref(),
            ],
        )
        .await?;
    } else if target.binding.checkout_root.exists() {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "The checkout is no longer a registered worktree.",
        ));
    }
    if delete_branch {
        let reference = format!("refs/heads/{}", target.branch);
        if !git(
            common,
            &[
                "--git-dir=.",
                "for-each-ref",
                "--format=%(refname)",
                &reference,
            ],
        )
        .await?
        .trim()
        .is_empty()
        {
            git(
                common,
                &["--git-dir=.", "branch", "-d", "--", &target.branch],
            )
            .await
            .map_err(|error| {
                TalosError::from_source(
                    error.error_code(),
                    "The worktree was removed, but its branch could not be safely deleted.",
                    error,
                )
            })?;
        }
    }
    Ok(())
}

/// Resolve both tips without accepting revision expressions, aliases or replacement objects.
pub(super) async fn snapshot(
    target: &WorktreeRemoval,
    operation_id: String,
    merged_into: String,
    expires_at: i64,
) -> TalosResult<GitWorktreeRemoval> {
    let root = &target.binding.checkout_root;
    let branch = git(root, &["branch", "--show-current"]).await?;
    if target.branch.is_empty()
        || branch.trim_end() != target.branch
        || merged_into == format!("refs/heads/{}", target.branch)
        || !(merged_into.starts_with("refs/heads/") || merged_into.starts_with("refs/remotes/"))
    {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Select a different, fully qualified integration branch for an attached worktree.",
        ));
    }
    git(root, &["check-ref-format", &merged_into]).await?;
    let refs = git(
        root,
        &[
            "for-each-ref",
            "--format=%(refname)%00%(objectname)%00%(symref)",
            &merged_into,
        ],
    )
    .await?;
    let merge_commit = refs
        .lines()
        .find_map(|line| {
            let (name, rest) = line.split_once('\0')?;
            let (oid, symref) = rest.split_once('\0')?;
            (name == merged_into && symref.is_empty()).then_some(oid)
        })
        .ok_or_else(|| {
            TalosError::new(
                ErrorCode::InvalidRequest,
                "The integration branch must exist and cannot be a symbolic reference.",
            )
        })?;
    let head = git(root, &["rev-parse", "--verify", "HEAD"]).await?;
    let head = head.trim_end();
    git(
        root,
        &[
            "--no-replace-objects",
            "merge-base",
            "--is-ancestor",
            head,
            merge_commit,
        ],
    )
    .await
    .map_err(|e| {
        TalosError::from_source(
            ErrorCode::Conflict,
            "The worktree is not verified as merged into the selected branch.",
            e,
        )
    })?;
    // Git status deliberately skips assume-unchanged and sparse index entries.
    // A normal worktree remove may discard local changes hidden by either flag.
    let index = git(root, &["ls-files", "-v", "-z"]).await?;
    if index
        .split_terminator('\0')
        .any(|entry| !entry.starts_with("H "))
    {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "Cannot verify all tracked files. Check the worktree index flags before removal.",
        ));
    }
    if !git(
        root,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignored",
            "--ignore-submodules=none",
        ],
    )
    .await?
    .is_empty()
    {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "Keep the worktree until all changes, untracked and ignored files have been cleared.",
        ));
    }
    Ok(GitWorktreeRemoval {
        operation_id,
        checkout: root.clone(),
        branch: target.branch.clone(),
        head: head.into(),
        merged_into,
        merge_commit: merge_commit.into(),
        expires_at,
        state: GitWorktreeRemovalState::PendingApproval,
    })
}
