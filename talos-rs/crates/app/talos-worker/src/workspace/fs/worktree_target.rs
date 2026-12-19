//! Allocate under the Worker mutation lock, before persisting the Started receipt.
use super::{git, path_error};
use std::{
    collections::HashSet,
    io::ErrorKind,
    path::{Path, PathBuf},
};
use talos_agent_store::WorkerExecutionStore;
use talos_error::{ErrorCode, TalosError, TalosResult};
use tokio::fs;
use uuid::Uuid;

fn task_name(name: Option<&str>) -> TalosResult<&str> {
    let name = name.unwrap_or("worktree");
    if !name.split('-').all(|word| {
        !word.is_empty()
            && word
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    }) {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Use a lowercase English kebab-case worktree task name.",
        ));
    }
    Ok(name)
}

async fn directory(path: PathBuf) -> TalosResult<PathBuf> {
    if let Err(error) = fs::create_dir(&path).await {
        if error.kind() != ErrorKind::AlreadyExists {
            return Err(path_error(error));
        }
    }
    if !fs::symlink_metadata(&path)
        .await
        .map_err(path_error)?
        .is_dir()
        || fs::canonicalize(&path).await.map_err(path_error)? != path
    {
        return Err(TalosError::authorization_denied());
    }
    Ok(path)
}

async fn root(home: &Path) -> TalosResult<PathBuf> {
    fs::create_dir_all(home).await.map_err(path_error)?;
    let home = fs::canonicalize(home).await.map_err(path_error)?;
    directory(home.join("worktrees")).await
}

async fn project(home: &Path, list: &str) -> TalosResult<PathBuf> {
    // The first porcelain record is the main worktree, even from a linked checkout.
    let name = list
        .split('\0')
        .next()
        .and_then(|line| line.strip_prefix("worktree "))
        .and_then(|path| Path::new(path).file_name())
        .ok_or_else(TalosError::authorization_denied)?;
    directory(root(home).await?.join(name)).await
}

pub(in crate::workspace::fs) async fn allocate(
    home: &Path,
    repo: &Path,
    requested: Option<&str>,
    store: &WorkerExecutionStore,
) -> TalosResult<String> {
    let task = task_name(requested)?;
    let list = git(repo, &["worktree", "list", "--porcelain", "-z"]).await?;
    let parent = project(home, &list).await?;
    let registered: HashSet<_> = list
        .split('\0')
        .filter_map(|field| field.strip_prefix("worktree "))
        .map(Path::new)
        .collect();
    let refs = git(
        repo,
        &["for-each-ref", "--format=%(refname)", "refs/heads/talos"],
    )
    .await?;
    let taken: HashSet<_> = refs
        .lines()
        .filter_map(|line| line.strip_prefix("refs/heads/talos/"))
        .filter_map(|name| name.split('/').next())
        .collect();
    for index in 1..=10_000 {
        let name = if index == 1 {
            task.to_owned()
        } else {
            format!("{task}-{index}")
        };
        let path = parent.join(&name);
        if taken.contains(name.as_str()) || registered.contains(path.as_path()) {
            continue;
        }
        match fs::symlink_metadata(&path).await {
            Ok(_) => continue, // Includes dangling links and empty directories.
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(path_error(error)),
        }
        if store
            .worktree_owner(&path.to_string_lossy())
            .await?
            .is_none()
        {
            // Keep the suffix stable if Git succeeds but the final receipt fails.
            return Ok(format!("{}:{name}", Uuid::new_v4()));
        }
    }
    Err(TalosError::new(
        ErrorCode::Conflict,
        "No available worktree name.",
    ))
}

pub(in crate::workspace::fs) async fn checkout(
    home: &Path,
    repo: &Path,
    operation: &str,
) -> TalosResult<PathBuf> {
    let (id, name) = match operation.split_once(':') {
        Some((id, name)) => (id, Some(task_name(Some(name))?)),
        None => (operation, None),
    };
    let id = Uuid::parse_str(id).map_err(|error| {
        TalosError::internal_with_source("Read worktree operation identity.", error)
    })?;
    match name {
        Some(name) => {
            let list = git(repo, &["worktree", "list", "--porcelain", "-z"]).await?;
            Ok(project(home, &list).await?.join(name))
        }
        // Started receipts from before named worktrees used a flat UUID path.
        None => Ok(root(home).await?.join(id.simple().to_string())),
    }
}
