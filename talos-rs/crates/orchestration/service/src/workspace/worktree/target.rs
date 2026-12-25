//! Allocate under the worktree mutation lock, before persisting the Started receipt.
use super::{git, path_error};
use std::{
    collections::HashSet,
    io::ErrorKind,
    path::{Path, PathBuf},
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::SqliteExecutionStore;
use tokio::fs;
use uuid::Uuid;

const MAX_SLUG_LEN: usize = 48;
const MAX_INDEX: usize = 10_000;

pub(super) fn valid_slug(name: &str) -> bool {
    name.len() <= MAX_SLUG_LEN
        && name.bytes().any(|b| b.is_ascii_lowercase())
        && name.split('-').all(|word| {
            !word.is_empty()
                && word
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
}

// Only the allocator may extend a full-length slug with a collision suffix.
fn valid_allocated_name(name: &str) -> bool {
    valid_slug(name)
        || name.rsplit_once('-').is_some_and(|(base, suffix)| {
            valid_slug(base)
                && !suffix.starts_with('0')
                && suffix.bytes().all(|b| b.is_ascii_digit())
                && suffix
                    .parse::<usize>()
                    .is_ok_and(|index| (2..=MAX_INDEX).contains(&index))
        })
}

/// Persisted Git identity, distinct from the caller's idempotency key.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum OperationId<'a> {
    Legacy(Uuid),
    Named { id: Uuid, name: &'a str },
}

impl<'a> OperationId<'a> {
    pub(super) fn decode(raw: &'a str) -> TalosResult<Self> {
        let (id, name) = raw
            .split_once(':')
            .map_or((raw, None), |(id, name)| (id, Some(name)));
        let id = Uuid::parse_str(id).map_err(|error| {
            TalosError::internal_with_source("Read worktree operation identity.", error)
        })?;
        match name {
            None => Ok(Self::Legacy(id)),
            Some(name) if valid_allocated_name(name) => Ok(Self::Named { id, name }),
            Some(_) => Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Invalid worktree operation name.",
            )),
        }
    }

    fn encode(&self) -> String {
        match self {
            Self::Legacy(id) => id.to_string(),
            Self::Named { id, name } => format!("{id}:{name}"),
        }
    }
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

pub(crate) async fn canonicalize_existing_ancestor(path: &Path) -> TalosResult<PathBuf> {
    let mut current = path.to_path_buf();
    let mut tail = Vec::new();
    loop {
        match fs::canonicalize(&current).await {
            Ok(mut base) => {
                for component in tail.into_iter().rev() {
                    base.push(component);
                }
                return Ok(base);
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {
                let Some(name) = current.file_name().map(std::ffi::OsStr::to_os_string) else {
                    return Err(path_error(error));
                };
                tail.push(name);
                if !current.pop() {
                    return Err(path_error(error));
                }
            }
            Err(error) => return Err(path_error(error)),
        }
    }
}

async fn validate_existing_dir(path: &Path) -> TalosResult<()> {
    match fs::symlink_metadata(path).await {
        Ok(meta) => {
            if !meta.is_dir() || fs::canonicalize(path).await.map_err(path_error)? != path {
                return Err(TalosError::authorization_denied());
            }
            Ok(())
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(path_error(error)),
    }
}

fn project_name(list: &str) -> TalosResult<&std::ffi::OsStr> {
    // The first porcelain record is the main worktree, even from a linked checkout.
    list.split('\0')
        .next()
        .and_then(|line| line.strip_prefix("worktree "))
        .and_then(|path| Path::new(path).file_name())
        .ok_or_else(TalosError::authorization_denied)
}

async fn preview_project(home: &Path, list: &str) -> TalosResult<PathBuf> {
    let home = canonicalize_existing_ancestor(home).await?;
    let worktrees = home.join("worktrees");
    validate_existing_dir(&worktrees).await?;
    let parent = worktrees.join(project_name(list)?);
    validate_existing_dir(&parent).await?;
    Ok(parent)
}

async fn project(home: &Path, list: &str) -> TalosResult<PathBuf> {
    directory(root(home).await?.join(project_name(list)?)).await
}

fn validate_requested_slug(requested: Option<&str>) -> TalosResult<&str> {
    let task = requested.unwrap_or("worktree");
    if !valid_slug(task) {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Use a lowercase kebab-case worktree name with at least one letter and at most 48 characters.",
        ));
    }
    Ok(task)
}

async fn find_available_slot(
    repo: &Path,
    list: &str,
    parent: &Path,
    task: &str,
    store: &SqliteExecutionStore,
) -> TalosResult<String> {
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
    for index in 1..=MAX_INDEX {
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
            return Ok(name);
        }
    }
    Err(TalosError::new(
        ErrorCode::Conflict,
        "No available worktree name.",
    ))
}

/// Compute the candidate checkout path without creating any directories on disk.
pub(super) async fn preview_checkout(
    home: &Path,
    repo: &Path,
    requested: Option<&str>,
    store: &SqliteExecutionStore,
) -> TalosResult<PathBuf> {
    let task = validate_requested_slug(requested)?;
    let list = git(repo, &["worktree", "list", "--porcelain", "-z"]).await?;
    let parent = preview_project(home, &list).await?;
    let name = find_available_slot(repo, &list, &parent, task, store).await?;
    Ok(parent.join(name))
}

pub(super) async fn allocate(
    home: &Path,
    repo: &Path,
    requested: Option<&str>,
    store: &SqliteExecutionStore,
) -> TalosResult<String> {
    let task = validate_requested_slug(requested)?;
    let list = git(repo, &["worktree", "list", "--porcelain", "-z"]).await?;
    let parent = project(home, &list).await?;
    let name = find_available_slot(repo, &list, &parent, task, store).await?;
    // Keep the suffix stable if Git succeeds but the final receipt fails.
    Ok(OperationId::Named {
        id: Uuid::new_v4(),
        name: &name,
    }
    .encode())
}

pub(super) async fn checkout(home: &Path, repo: &Path, operation: &str) -> TalosResult<PathBuf> {
    match OperationId::decode(operation)? {
        OperationId::Named { name, .. } => {
            let list = git(repo, &["worktree", "list", "--porcelain", "-z"]).await?;
            Ok(project(home, &list).await?.join(name))
        }
        // Started receipts from before named worktrees used a flat UUID path.
        OperationId::Legacy(id) => Ok(root(home).await?.join(id.simple().to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operation_codec_accepts_legacy_and_allocator_suffixes_only() {
        let id = Uuid::new_v4();
        let full = "a".repeat(MAX_SLUG_LEN);
        assert!(valid_slug(&full));
        assert!(!valid_slug(&format!("{full}-2")));
        for raw in [
            id.to_string(),
            format!("{id}:fix-v2"),
            format!("{id}:{full}-2"),
            format!("{id}:{full}-{MAX_INDEX}"),
        ] {
            assert_eq!(OperationId::decode(&raw).unwrap().encode(), raw);
        }
        assert!(OperationId::decode("not-uuid:fix").is_err());
        for name in [
            "",
            "123",
            "a--b",
            "../other",
            "a:b",
            "UP",
            &format!("{full}a"),
            &format!("{full}-01"),
            &format!("{full}-10001"),
        ] {
            assert!(!valid_slug(name));
            assert!(OperationId::decode(&format!("{id}:{name}")).is_err());
        }
    }
}
