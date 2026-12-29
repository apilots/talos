//! Applies typed branch and worktree placement in the execution environment.
use super::{git, git_identity, linked_checkout, path_error, target};
use std::path::Path;
use std::time::Duration;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{GitPlacement, SessionWorktreeBinding};

const FETCH_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone)]
pub(crate) struct PlacementOptions {
    pub branch_prefix: String,
    pub fetch_before_create: bool,
}

impl Default for PlacementOptions {
    fn default() -> Self {
        Self {
            branch_prefix: talos_config::DEFAULT_GIT_BRANCH_PREFIX.to_string(),
            fetch_before_create: false,
        }
    }
}

#[allow(dead_code)]
pub(crate) async fn place(
    target: &Path,
    directory: &Path,
    expected_common_directory: Option<&Path>,
    operation_id: &str,
    placement: GitPlacement,
) -> TalosResult<SessionWorktreeBinding> {
    place_with_options(
        target,
        directory,
        expected_common_directory,
        operation_id,
        placement,
        &PlacementOptions::default(),
    )
    .await
}

pub(crate) async fn place_with_options(
    target: &Path,
    directory: &Path,
    expected_common_directory: Option<&Path>,
    operation_id: &str,
    placement: GitPlacement,
    options: &PlacementOptions,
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
            let branch = identity
                .branch
                .unwrap_or_else(|| format!("{}{name}", options.branch_prefix));
            let (binding, created) = match tokio::fs::symlink_metadata(checkout).await {
                Ok(entry) if entry.is_dir() => (linked_checkout(checkout).await?, false),
                Ok(_) => return Err(TalosError::authorization_denied()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    if options.fetch_before_create {
                        fetch_remotes_if_configured(root).await?;
                    }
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

async fn fetch_remotes_if_configured(directory: &Path) -> TalosResult<()> {
    let remotes = git(directory, &["remote"]).await?;
    if remotes.trim().is_empty() {
        return Ok(());
    }
    let mut command = tokio::process::Command::new("git");
    command
        .current_dir(directory)
        .env_remove("GIT_DIR")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .args(["-c", "core.hooksPath=/dev/null", "fetch", "--prune"]);
    let output = tokio::time::timeout(FETCH_TIMEOUT, command.output())
        .await
        .map_err(|_| {
            TalosError::new(
                ErrorCode::Timeout,
                "Fetching remote updates before creating the worktree timed out.",
            )
        })?
        .map_err(|error| {
            TalosError::internal_with_source("Run Git fetch before creating the worktree.", error)
        })?;
    if !output.status.success() {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "Could not fetch remote updates before creating the worktree.",
        )
        .context(format!("git fetch --prune exited with {}", output.status)));
    }
    Ok(())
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
