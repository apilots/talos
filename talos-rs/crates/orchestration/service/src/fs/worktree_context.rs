//! Read local and remote-tracking refs without changing the selected checkout.

use std::{io::ErrorKind, path::Path};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{GitBranchKind, GitBranchRef, GitCheckoutContext, GitCheckoutResponse};

use super::{git, git_identity, path_error};

pub(crate) async fn inspect(directory: &Path) -> TalosResult<GitCheckoutResponse> {
    let directory = tokio::fs::canonicalize(directory)
        .await
        .map_err(path_error)?;
    // Distinguish a plain directory from a repository whose Git command fails.
    // Nested directories and linked worktrees both have an ancestor marker.
    for ancestor in directory.ancestors() {
        match tokio::fs::symlink_metadata(ancestor.join(".git")).await {
            Ok(_) => {
                let identity = git_identity(&directory).await?;
                let checkout = branch_context(&identity.checkout_root).await?;
                return Ok(GitCheckoutResponse {
                    checkout: Some(checkout),
                });
            }
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(path_error(error)),
        }
    }
    Ok(GitCheckoutResponse { checkout: None })
}

async fn branch_context(root: &Path) -> TalosResult<GitCheckoutContext> {
    const MAX_BRANCHES: usize = 10_000;
    let current = git(root, &["branch", "--show-current"]).await?;
    let limit = format!("--count={}", MAX_BRANCHES + 1);
    let raw = git(
        root,
        &[
            "for-each-ref",
            &limit,
            "--format=%(refname)%00%(symref)",
            "refs/heads",
            "refs/remotes",
        ],
    )
    .await?;
    let mut branches = Vec::new();
    for line in raw.lines() {
        let (reference, target) = line
            .split_once('\0')
            .ok_or_else(|| TalosError::internal("Git did not return a branch reference record."))?;
        if !target.is_empty() {
            continue;
        }
        let (name, kind) = if let Some(name) = reference.strip_prefix("refs/heads/") {
            (name, GitBranchKind::Local)
        } else if let Some(name) = reference.strip_prefix("refs/remotes/") {
            (name, GitBranchKind::RemoteTracking)
        } else {
            continue;
        };
        branches.push(GitBranchRef {
            full_ref: reference.into(),
            name: name.into(),
            kind,
        });
    }
    if raw.lines().count() > MAX_BRANCHES {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "This checkout has too many branches to list.",
        ));
    }
    let current = current.trim_end();
    Ok(GitCheckoutContext {
        checkout_root: root.to_string_lossy().into_owned(),
        current_branch: (!current.is_empty()).then(|| format!("refs/heads/{current}")),
        branches,
    })
}

#[cfg(test)]
#[path = "worktree_context_tests.rs"]
mod tests;
