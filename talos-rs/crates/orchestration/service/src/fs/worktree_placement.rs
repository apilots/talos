//! Applies typed branch and worktree placement on the execution Worker.
use super::{git, git_identity, git_with_reflog, linked_checkout, path_error};
use std::path::Path;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{GitPlacement, SessionWorktreeBinding};

pub(crate) fn managed_branch_name(operation_id: uuid::Uuid) -> String {
    format!("talos/{}", operation_id.simple())
}

pub(super) async fn place(
    home: &Path,
    directory: &Path,
    expected_common_directory: Option<&Path>,
    operation_id: uuid::Uuid,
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
            mutate(root, &["switch", "--no-guess", "--", &name], None).await?;
            Ok(source)
        }
        GitPlacement::CreateBranch { name, base_ref } => {
            validate_branch(root, &name).await?;
            let marker = format!("talos placement {}", operation_id.simple());
            let active = git(root, &["branch", "--show-current"]).await?;
            if active.trim_end() == name {
                let latest = git(root, &["reflog", "show", "-1", "--format=%gs", "HEAD"]).await?;
                if latest.trim_end() == marker {
                    return Ok(source);
                }
            }
            let commit = commit_for(root, base_ref.as_deref()).await?;
            mutate(root, &["switch", "-c", &name, "--", &commit], Some(&marker)).await?;
            Ok(source)
        }
        GitPlacement::CreateWorktree { base_ref } => {
            let branch = managed_branch_name(operation_id);
            let directory = home.join("worktrees");
            tokio::fs::create_dir_all(&directory)
                .await
                .map_err(path_error)?;
            if !tokio::fs::symlink_metadata(&directory)
                .await
                .map_err(path_error)?
                .is_dir()
            {
                return Err(TalosError::authorization_denied());
            }
            let directory = tokio::fs::canonicalize(&directory)
                .await
                .map_err(path_error)?;
            let checkout = directory.join(operation_id.simple().to_string());
            let binding = match tokio::fs::symlink_metadata(&checkout).await {
                Ok(entry) if entry.is_dir() => linked_checkout(&checkout).await?,
                Ok(_) => return Err(TalosError::authorization_denied()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    let commit = commit_for(root, base_ref.as_deref()).await?;
                    let path = checkout.to_str().ok_or_else(|| {
                        TalosError::new(
                            ErrorCode::InvalidRequest,
                            "The worktree path must be valid UTF-8.",
                        )
                    })?;
                    mutate(
                        root,
                        &["worktree", "add", "-b", &branch, "--", path, &commit],
                        None,
                    )
                    .await?;
                    linked_checkout(&checkout).await?
                }
                Err(error) => return Err(path_error(error)),
            };
            let actual_branch =
                git(&binding.checkout_root, &["symbolic-ref", "--short", "HEAD"]).await?;
            if binding.checkout_root != checkout || actual_branch.trim_end() != branch {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "The worktree no longer matches the requested checkout.",
                ));
            }
            same_repository(&source, binding)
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

async fn mutate(
    directory: &Path,
    operation: &[&str],
    reflog_action: Option<&str>,
) -> TalosResult<()> {
    let mut args = vec!["-c", "core.hooksPath=/dev/null"];
    if reflog_action.is_some() {
        args.extend(["-c", "core.logAllRefUpdates=always"]);
    }
    args.extend(operation);
    match git_with_reflog(directory, &args, reflog_action).await {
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
#[path = "worktree_placement_tests.rs"]
pub(super) mod tests;
