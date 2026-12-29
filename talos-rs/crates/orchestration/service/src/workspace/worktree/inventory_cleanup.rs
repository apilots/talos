//! Helper utilities for worktree inventory discovery, integration-branch lookup, and scoped missing-metadata cleanup.
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use talos_error::{ErrorCode, TalosError, TalosResult};

use super::{git, linked_checkout};

pub(super) async fn resolve_default_integration_ref(
    root: &Path,
    branch: &str,
) -> TalosResult<String> {
    let own_ref = format!("refs/heads/{branch}");
    let mut candidates = Vec::new();
    if let Ok(origin_head) = git(
        root,
        &["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"],
    )
    .await
    {
        let trimmed = origin_head.trim();
        if trimmed.starts_with("refs/remotes/") && trimmed != own_ref {
            candidates.push(trimmed.to_owned());
        }
    }
    for fallback in ["refs/heads/main", "refs/heads/master"] {
        if fallback != own_ref {
            candidates.push(fallback.to_owned());
        }
    }
    for candidate in candidates {
        let Ok(refs) = git(
            root,
            &[
                "for-each-ref",
                "--format=%(refname)%00%(symref)",
                &candidate,
            ],
        )
        .await
        else {
            continue;
        };
        if refs.lines().any(|line| {
            line.split_once('\0')
                .is_some_and(|(name, symref)| name == candidate && symref.is_empty())
        }) {
            return Ok(candidate);
        }
    }
    Err(TalosError::new(
        ErrorCode::Conflict,
        "Could not determine an integration branch to verify that this worktree is merged.",
    ))
}

async fn read_gitdir_target(git_directory: &Path) -> TalosResult<PathBuf> {
    let gitdir_file = git_directory.join("gitdir");
    let gitdir_meta = tokio::fs::symlink_metadata(&gitdir_file)
        .await
        .map_err(super::path_error)?;
    if !gitdir_meta.is_file() {
        return Err(TalosError::authorization_denied());
    }
    let backlink = tokio::fs::read_to_string(&gitdir_file)
        .await
        .map_err(super::path_error)?;
    Ok(git_directory.join(backlink.trim_end_matches(['\r', '\n'])))
}

async fn gitdir_matches_checkout(recorded_target: &Path, checkout: &Path) -> bool {
    let expected = checkout.join(".git");
    if recorded_target == expected {
        return true;
    }
    let normalized_recorded = super::target::canonicalize_existing_ancestor(recorded_target)
        .await
        .ok();
    let normalized_expected = super::target::canonicalize_existing_ancestor(&expected)
        .await
        .ok();
    matches!(
        (normalized_recorded, normalized_expected),
        (Some(left), Some(right)) if left == right
    )
}

pub(super) async fn remove_single_missing_worktree_metadata(
    common: &Path,
    git_directory: &Path,
    expected_checkout: &Path,
) -> TalosResult<()> {
    let worktrees_dir = common.join("worktrees");
    if git_directory.parent() != Some(worktrees_dir.as_path()) {
        return Err(TalosError::authorization_denied());
    }
    let Some(name) = git_directory.file_name() else {
        return Err(TalosError::authorization_denied());
    };
    if Path::new(name).components().count() != 1 {
        return Err(TalosError::authorization_denied());
    }
    let meta = match tokio::fs::symlink_metadata(git_directory).await {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(super::path_error(error)),
    };
    if !meta.is_dir()
        || tokio::fs::canonicalize(git_directory)
            .await
            .map_err(super::path_error)?
            != git_directory
    {
        return Err(TalosError::authorization_denied());
    }
    match tokio::fs::symlink_metadata(git_directory.join("locked")).await {
        Ok(_) => {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Cannot remove a locked worktree. Unlock it before removing.",
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(super::path_error(error)),
    }
    let recorded_target = read_gitdir_target(git_directory).await?;
    if !gitdir_matches_checkout(&recorded_target, expected_checkout).await {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "Worktree metadata no longer points to the missing checkout.",
        ));
    }
    tokio::fs::remove_dir_all(git_directory)
        .await
        .map_err(super::path_error)?;
    Ok(())
}

pub(super) async fn find_missing_worktree_metadata(
    common_dirs: &BTreeSet<PathBuf>,
    canonical_checkout: &Path,
    requested_checkout: &Path,
) -> TalosResult<Vec<(PathBuf, PathBuf, PathBuf)>> {
    let mut matches = Vec::new();
    for common in common_dirs {
        let worktrees_dir = common.join("worktrees");
        let mut entries = match tokio::fs::read_dir(&worktrees_dir).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(super::path_error(error)),
        };
        while let Some(entry) = entries.next_entry().await.map_err(super::path_error)? {
            let entry_path = entry.path();
            let meta = match tokio::fs::symlink_metadata(&entry_path).await {
                Ok(meta) => meta,
                Err(_) => continue,
            };
            if !meta.is_dir() {
                continue;
            }
            let Ok(resolved) = tokio::fs::canonicalize(&entry_path).await else {
                continue;
            };
            if resolved != entry_path {
                continue;
            }
            let Ok(recorded_target) = read_gitdir_target(&entry_path).await else {
                continue;
            };
            if gitdir_matches_checkout(&recorded_target, canonical_checkout).await {
                matches.push((common.clone(), entry_path, canonical_checkout.to_path_buf()));
            } else if requested_checkout != canonical_checkout
                && gitdir_matches_checkout(&recorded_target, requested_checkout).await
            {
                matches.push((common.clone(), entry_path, requested_checkout.to_path_buf()));
            }
        }
    }
    Ok(matches)
}

pub(super) async fn discover_common_dirs_under(root: &Path, common_dirs: &mut BTreeSet<PathBuf>) {
    let Ok(mut projects) = tokio::fs::read_dir(root).await else {
        return;
    };
    while let Ok(Some(project_entry)) = projects.next_entry().await {
        let project_path = project_entry.path();
        if !project_entry.file_type().await.is_ok_and(|ft| ft.is_dir()) {
            continue;
        }
        let Ok(mut slots) = tokio::fs::read_dir(&project_path).await else {
            continue;
        };
        while let Ok(Some(slot_entry)) = slots.next_entry().await {
            let slot_path = slot_entry.path();
            if !slot_entry.file_type().await.is_ok_and(|ft| ft.is_dir()) {
                continue;
            }
            if let Ok(binding) = linked_checkout(&slot_path).await {
                common_dirs.insert(binding.git_common_directory);
            }
        }
    }
}
