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
pub(super) struct OperationId<'a> {
    pub(super) id: Uuid,
    pub(super) name: &'a str,
}

impl<'a> OperationId<'a> {
    pub(super) fn decode(raw: &'a str) -> TalosResult<Self> {
        let (id, name) = raw
            .split_once(':')
            .filter(|(_, name)| valid_allocated_name(name))
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Invalid worktree operation name.",
                )
            })?;
        let id = Uuid::parse_str(id).map_err(|error| {
            TalosError::internal_with_source("Read worktree operation identity.", error)
        })?;
        Ok(Self { id, name })
    }

    fn encode(&self) -> String {
        format!("{}:{}", self.id, self.name)
    }
}

async fn ensure_dir(path: &Path, create: bool) -> TalosResult<()> {
    if create {
        if let Err(error) = fs::create_dir(path).await {
            if error.kind() != ErrorKind::AlreadyExists {
                return Err(path_error(error));
            }
        }
    }
    match fs::symlink_metadata(path).await {
        Ok(meta) if meta.is_dir() && fs::canonicalize(path).await.map_err(path_error)? == path => {
            Ok(())
        }
        Ok(_) => Err(TalosError::authorization_denied()),
        Err(error) if !create && error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(path_error(error)),
    }
}

pub(crate) async fn canonicalize_existing_ancestor(path: &Path) -> TalosResult<PathBuf> {
    let mut current = path.to_path_buf();
    let mut tail = Vec::new();
    loop {
        match fs::canonicalize(&current).await {
            Ok(mut base) => {
                tail.into_iter().rev().for_each(|c| base.push(c));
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

async fn resolve_project(worktree_root: &Path, list: &str, create: bool) -> TalosResult<PathBuf> {
    let parent = worktree_root
        .parent()
        .ok_or_else(TalosError::authorization_denied)?;
    let leaf = worktree_root
        .file_name()
        .ok_or_else(TalosError::authorization_denied)?;
    let canonical_parent = if create {
        fs::create_dir_all(parent).await.map_err(path_error)?;
        fs::canonicalize(parent).await.map_err(path_error)?
    } else {
        canonicalize_existing_ancestor(parent).await?
    };
    let mut dir = canonical_parent.join(leaf);
    ensure_dir(&dir, create).await?;
    // The first porcelain record is the main worktree, even from a linked checkout.
    let name = list
        .split('\0')
        .next()
        .and_then(|line| line.strip_prefix("worktree "))
        .and_then(|path| Path::new(path).file_name())
        .ok_or_else(TalosError::authorization_denied)?;
    dir.push(name);
    ensure_dir(&dir, create).await?;
    Ok(dir)
}

async fn resolve_slot(
    worktree_root: &Path,
    branch_prefix: &str,
    repo: &Path,
    requested: Option<&str>,
    store: &SqliteExecutionStore,
    create: bool,
) -> TalosResult<(String, PathBuf)> {
    let task = requested.unwrap_or("worktree");
    if !valid_slug(task) {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Use a lowercase kebab-case worktree name with at least one letter and at most 48 characters.",
        ));
    }
    let list = git(repo, &["worktree", "list", "--porcelain", "-z"]).await?;
    let parent = resolve_project(worktree_root, &list, create).await?;
    let registered: HashSet<_> = list
        .split('\0')
        .filter_map(|field| field.strip_prefix("worktree "))
        .map(Path::new)
        .collect();
    let refs = git(repo, &["for-each-ref", "--format=%(refname)", "refs/heads"]).await?;
    let full_prefix = format!("refs/heads/{branch_prefix}");
    let taken: HashSet<_> = refs
        .lines()
        .filter_map(|line| line.strip_prefix(&full_prefix))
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
            return Ok((name, path));
        }
    }
    Err(TalosError::new(
        ErrorCode::Conflict,
        "No available worktree name.",
    ))
}

/// Compute the candidate checkout path without creating any directories on disk.
pub(super) async fn preview_checkout(
    worktree_root: &Path,
    branch_prefix: &str,
    repo: &Path,
    requested: Option<&str>,
    store: &SqliteExecutionStore,
) -> TalosResult<PathBuf> {
    Ok(
        resolve_slot(worktree_root, branch_prefix, repo, requested, store, false)
            .await?
            .1,
    )
}

pub(super) async fn allocate(
    worktree_root: &Path,
    branch_prefix: &str,
    repo: &Path,
    requested: Option<&str>,
    store: &SqliteExecutionStore,
) -> TalosResult<String> {
    let (name, _) =
        resolve_slot(worktree_root, branch_prefix, repo, requested, store, true).await?;
    // Keep the suffix stable if Git succeeds but the final receipt fails.
    Ok(OperationId {
        id: Uuid::new_v4(),
        name: &name,
    }
    .encode())
}

pub(super) async fn checkout(
    worktree_root: &Path,
    repo: &Path,
    operation: &str,
) -> TalosResult<PathBuf> {
    let operation = OperationId::decode(operation)?;
    let list = git(repo, &["worktree", "list", "--porcelain", "-z"]).await?;
    Ok(resolve_project(worktree_root, &list, true)
        .await?
        .join(operation.name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operation_codec_requires_a_name_and_accepts_allocator_suffixes() {
        let id = Uuid::new_v4();
        let full = "a".repeat(MAX_SLUG_LEN);
        assert!(valid_slug(&full));
        assert!(!valid_slug(&format!("{full}-2")));
        assert!(OperationId::decode(&id.to_string()).is_err());
        for raw in [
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
