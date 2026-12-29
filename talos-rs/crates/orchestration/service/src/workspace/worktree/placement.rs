//! Applies typed branch and worktree placement in the execution environment.
use super::{git, git_identity, linked_checkout, path_error, target};
use std::path::Path;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{GitPlacement, SessionWorktreeBinding};

pub(crate) async fn place(
    target: &Path,
    directory: &Path,
    expected_common_directory: Option<&Path>,
    operation_id: &str,
    placement: GitPlacement,
) -> TalosResult<SessionWorktreeBinding> {
    let source = git_identity(directory).await?;
    if expected_common_directory.is_some_and(|expected| expected != source.git_common_directory) {
        return Err(TalosError::authorization_denied());
    }
    let root = &source.checkout_root;
    match placement {
        GitPlacement::CheckoutBranch { name } => {
            validate_branch(root, &name).await?;
            commit_for(root, Some(&format!("refs/heads/{name}"))).await?;
            mutate(root, &["switch", "--no-guess", "--", &name]).await?;
            Ok(source)
        }
        GitPlacement::CreateBranch { name, base_ref } => {
            validate_branch(root, &name).await?;
            let commit = commit_for(root, base_ref.as_deref()).await?;
            mutate(root, &["switch", "-c", &name, "--", &commit]).await?;
            Ok(source)
        }
        GitPlacement::CreateWorktree { base_ref, .. } => {
            let identity = target::OperationId::decode(operation_id)?;
            let checkout = target;
            let name = checkout
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(TalosError::authorization_denied)?;
            if name != identity.name {
                return Err(TalosError::authorization_denied());
            }
            let branch = format!("talos/{name}");
            let (binding, created) = match tokio::fs::symlink_metadata(checkout).await {
                Ok(entry) if entry.is_dir() => (linked_checkout(checkout).await?, false),
                Ok(_) => return Err(TalosError::authorization_denied()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    let commit = worktree_commit(root, base_ref.as_deref()).await?;
                    let path = checkout.to_str().ok_or_else(|| {
                        TalosError::new(
                            ErrorCode::InvalidRequest,
                            "The worktree path must be valid UTF-8.",
                        )
                    })?;
                    let parent = checkout
                        .parent()
                        .ok_or_else(TalosError::authorization_denied)?;
                    if tokio::fs::canonicalize(parent).await.map_err(path_error)? != parent {
                        return Err(TalosError::authorization_denied());
                    }
                    mutate(
                        root,
                        &["worktree", "add", "-b", &branch, "--", path, &commit],
                    )
                    .await?;
                    (linked_checkout(checkout).await?, true)
                }
                Err(error) => return Err(path_error(error)),
            };
            let binding = same_repository(&source, binding)?;
            let actual_branch = git(&binding.checkout_root, &["symbolic-ref", "HEAD"]).await?;
            if binding.checkout_root != checkout
                || actual_branch.trim_end() != format!("refs/heads/{branch}")
            {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "The worktree no longer matches the requested checkout.",
                ));
            }
            // A different operation can reuse the same name after an interruption.
            // Keep proof in Git's per-checkout metadata, never in tracked files.
            let marker = binding.git_directory.join(format!("talos-{}", identity.id));
            if created {
                tokio::fs::File::create_new(marker)
                    .await
                    .map_err(path_error)?;
            } else if !tokio::fs::symlink_metadata(marker)
                .await
                .is_ok_and(|m| m.is_file())
            {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "The checkout belongs to another worktree operation.",
                ));
            }
            Ok(binding)
        }
        GitPlacement::BindWorktree { checkout } => {
            same_repository(&source, linked_checkout(&checkout).await?)
        }
    }
}

fn same_repository(
    source: &SessionWorktreeBinding,
    binding: SessionWorktreeBinding,
) -> TalosResult<SessionWorktreeBinding> {
    if binding.git_common_directory != source.git_common_directory {
        return Err(TalosError::authorization_denied());
    }
    Ok(binding)
}

async fn validate_branch(directory: &Path, name: &str) -> TalosResult<()> {
    // Reject previous-checkout expressions such as @{-1} and option-like names.
    if name.starts_with('-') {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Invalid Git branch name.",
        ));
    }
    git(
        directory,
        &["check-ref-format", &format!("refs/heads/{name}")],
    )
    .await?;
    Ok(())
}

async fn worktree_commit(directory: &Path, base: Option<&str>) -> TalosResult<String> {
    let resolved;
    let base = match base {
        Some(name) if !name.starts_with("refs/") => {
            let context = super::inspect(directory)
                .await?
                .checkout
                .ok_or_else(TalosError::authorization_denied)?;
            let mut matches = context
                .branches
                .into_iter()
                .filter(|branch| branch.name == name);
            resolved = matches
                .next()
                .filter(|_| matches.next().is_none())
                .ok_or_else(|| {
                    TalosError::new(
                        ErrorCode::InvalidRequest,
                        "Select an unambiguous local or remote-tracking branch.",
                    )
                })?;
            Some(resolved.full_ref.as_str())
        }
        other => other,
    };
    commit_for(directory, base).await
}

async fn commit_for(directory: &Path, base: Option<&str>) -> TalosResult<String> {
    if let Some(reference) = base {
        if !reference.starts_with("refs/heads/") && !reference.starts_with("refs/remotes/") {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Select a local or remote-tracking Git branch.",
            ));
        }
        git(directory, &["check-ref-format", reference]).await?;
    }
    let revision = format!("{}^{{commit}}", base.unwrap_or("HEAD"));
    git(
        directory,
        &["rev-parse", "--verify", "--end-of-options", &revision],
    )
    .await
    .map(|commit| commit.trim_end().into())
}

async fn mutate(directory: &Path, operation: &[&str]) -> TalosResult<()> {
    let mut args = vec!["-c", "core.hooksPath=/dev/null"];
    args.extend(operation);
    match git(directory, &args).await {
        Ok(_) => Ok(()),
        Err(error) if error.is_code(ErrorCode::InvalidRequest) => Err(TalosError::from_source(
            ErrorCode::Conflict,
            "Git could not apply the placement to this checkout. Check the branch and working tree.",
            error,
        )),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
#[path = "placement_tests.rs"]
pub(in crate::workspace::worktree) mod tests;
