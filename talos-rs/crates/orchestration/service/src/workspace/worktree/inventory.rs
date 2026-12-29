//! Computer-level worktree inventory and safe manual removal.
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use agent_protocol::acp_binding::{provider_id, AcpBindingKey, NativeMove};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::WorktreeBindingRow;
use talos_types::{
    WorktreeInventoryItem, WorktreeInventoryListResponse, WorktreeInventoryRemoveResponse,
    WorktreeInventoryRepo, WorktreeInventorySession, WorktreeInventoryState,
};

use super::inventory_cleanup::{
    discover_common_dirs_under, find_missing_worktree_metadata,
    remove_single_missing_worktree_metadata, resolve_default_integration_ref,
};
use super::{git, linked_checkout, remove as removal, WorktreeService};

struct DiscoveredWorktree {
    checkout: PathBuf,
    branch: Option<String>,
    missing: bool,
}

impl WorktreeService {
    pub(crate) async fn list_inventory(
        &self,
        session_titles: &HashMap<String, Option<String>>,
    ) -> TalosResult<WorktreeInventoryListResponse> {
        let bindings = self.store.list_worktree_bindings().await?;
        let active_contexts = self.store.active_worktree_contexts().await?;

        let mut sessions_by_checkout: HashMap<PathBuf, Vec<WorktreeInventorySession>> =
            HashMap::new();
        let mut common_dirs: BTreeSet<PathBuf> = BTreeSet::new();
        let mut bindings_by_common: HashMap<PathBuf, Vec<WorktreeBindingRow>> = HashMap::new();

        for row in bindings {
            let checkout = row.binding.checkout_root.clone();
            let common = row.binding.git_common_directory.clone();
            let title = session_titles
                .get(&row.session_id)
                .cloned()
                .flatten()
                .filter(|value| !value.trim().is_empty());
            sessions_by_checkout
                .entry(checkout)
                .or_default()
                .push(WorktreeInventorySession {
                    session_id: row.session_id.clone(),
                    title,
                    active_turn: row.active_turn,
                });
            common_dirs.insert(common.clone());
            bindings_by_common.entry(common).or_default().push(row);
        }

        for root in self.inventory_scan_roots()? {
            discover_common_dirs_under(&root, &mut common_dirs).await;
        }

        let mut repos = Vec::new();
        for common in common_dirs {
            let Some(repo) = self
                .build_repo_inventory(
                    &common,
                    bindings_by_common.get(&common).map(Vec::as_slice),
                    &sessions_by_checkout,
                    &active_contexts,
                )
                .await?
            else {
                continue;
            };
            repos.push(repo);
        }

        repos.sort_by(|left, right| {
            left.repo_name
                .cmp(&right.repo_name)
                .then_with(|| left.repo_root.cmp(&right.repo_root))
        });

        Ok(WorktreeInventoryListResponse {
            default_root: self.default_worktree_root(),
            repos,
        })
    }

    pub(crate) async fn remove_inventory_checkout(
        &self,
        checkout: &Path,
        merged_into: Option<&str>,
        unbound_directories: &HashMap<String, PathBuf>,
    ) -> TalosResult<WorktreeInventoryRemoveResponse> {
        if !checkout.is_absolute() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Select an absolute worktree checkout path.",
            ));
        }

        let _guard = self.execution_guard().await?;
        let exists = tokio::fs::try_exists(checkout)
            .await
            .map_err(super::path_error)?;
        if !exists {
            return self
                .remove_missing_inventory_checkout(checkout, unbound_directories)
                .await;
        }

        let canonical = tokio::fs::canonicalize(checkout)
            .await
            .map_err(super::path_error)?;
        let binding = linked_checkout(&canonical).await?;
        if canonical != binding.checkout_root {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Select the exact root of a linked worktree checkout.",
            ));
        }

        self.ensure_checkout_inactive(&binding.checkout_root, checkout)
            .await?;
        let unbinds = self
            .prepare_inventory_unbinds(&binding.checkout_root, checkout, unbound_directories)
            .await?;

        let branch_raw = git(&binding.checkout_root, &["branch", "--show-current"]).await?;
        let branch = branch_raw.trim().to_owned();
        if branch.is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Cannot safely remove a detached HEAD worktree without an attached branch.",
            ));
        }

        let integration_ref = match merged_into.map(str::trim).filter(|value| !value.is_empty()) {
            Some(explicit) => explicit.to_owned(),
            None => resolve_default_integration_ref(&binding.checkout_root, &branch).await?,
        };
        removal::verify_merged_into(&binding.checkout_root, &branch, &integration_ref).await?;
        removal::verify_clean_worktree(&binding.checkout_root).await?;

        let path = binding.checkout_root.to_string_lossy();
        git(
            &binding.git_common_directory,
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

        self.apply_inventory_unbinds(&unbinds).await?;

        Ok(WorktreeInventoryRemoveResponse {
            removed: true,
            checkout: binding.checkout_root,
            branch: Some(branch),
        })
    }

    async fn remove_missing_inventory_checkout(
        &self,
        checkout: &Path,
        unbound_directories: &HashMap<String, PathBuf>,
    ) -> TalosResult<WorktreeInventoryRemoveResponse> {
        let canonical = super::target::canonicalize_existing_ancestor(checkout)
            .await
            .unwrap_or_else(|_| checkout.to_path_buf());
        let bindings = self.store.list_worktree_bindings().await?;
        self.ensure_checkout_inactive(&canonical, checkout).await?;
        let unbinds = self
            .prepare_inventory_unbinds(&canonical, checkout, unbound_directories)
            .await?;

        let mut metadata_targets: Vec<(PathBuf, PathBuf, PathBuf)> = Vec::new();
        let mut seen_metadata = BTreeSet::new();
        for (row, _) in &unbinds {
            let key = (
                row.binding.git_common_directory.clone(),
                row.binding.git_directory.clone(),
            );
            if seen_metadata.insert(key) {
                metadata_targets.push((
                    row.binding.git_common_directory.clone(),
                    row.binding.git_directory.clone(),
                    row.binding.checkout_root.clone(),
                ));
            }
        }

        if metadata_targets.is_empty() {
            let mut common_dirs: BTreeSet<PathBuf> = bindings
                .iter()
                .map(|row| row.binding.git_common_directory.clone())
                .collect();
            for root in self.inventory_scan_roots()? {
                discover_common_dirs_under(&root, &mut common_dirs).await;
            }
            for target in find_missing_worktree_metadata(&common_dirs, &canonical, checkout).await?
            {
                let key = (target.0.clone(), target.1.clone());
                if seen_metadata.insert(key) {
                    metadata_targets.push(target);
                }
            }
            if metadata_targets.len() > 1 {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "The missing worktree path matches multiple repositories and cannot be removed safely.",
                ));
            }
        }

        if unbinds.is_empty() && metadata_targets.is_empty() {
            return Err(TalosError::new(
                ErrorCode::ResourceNotFound,
                "The selected worktree was not found.",
            ));
        }

        for (common, git_directory, expected_checkout) in &metadata_targets {
            remove_single_missing_worktree_metadata(common, git_directory, expected_checkout)
                .await?;
        }
        self.apply_inventory_unbinds(&unbinds).await?;

        Ok(WorktreeInventoryRemoveResponse {
            removed: true,
            checkout: canonical,
            branch: None,
        })
    }

    async fn prepare_inventory_unbinds(
        &self,
        checkout_root: &Path,
        requested: &Path,
        unbound_directories: &HashMap<String, PathBuf>,
    ) -> TalosResult<Vec<(WorktreeBindingRow, Option<NativeMove>)>> {
        let bindings = self.store.list_worktree_bindings().await?;
        let mut planned = Vec::new();
        for row in bindings {
            if row.binding.checkout_root != checkout_root && row.binding.checkout_root != requested
            {
                continue;
            }
            let native = match self.native_binding(&row.session_id).await? {
                None => None,
                Some((scope, prior, expected)) => {
                    let resolved_cwd = super::target::canonicalize_existing_ancestor(&prior.cwd)
                        .await
                        .unwrap_or_else(|_| prior.cwd.clone());
                    let attached = prior.moving_to.is_some()
                        || resolved_cwd.starts_with(checkout_root)
                        || prior.cwd.starts_with(checkout_root)
                        || prior.cwd.starts_with(requested);
                    if !attached {
                        None
                    } else if !prior.fresh || prior.moving_to.is_some() {
                        return Err(TalosError::new(
                            ErrorCode::Conflict,
                            "Cannot remove a worktree while an external Agent session is attached. Switch or unbind that session first.",
                        ));
                    } else {
                        let target_dir =
                            unbound_directories.get(&row.session_id).ok_or_else(|| {
                                TalosError::new(
                                    ErrorCode::Conflict,
                                    "Cannot determine the original directory for the attached Agent session.",
                                )
                            })?;
                        let restored_cwd = tokio::fs::canonicalize(target_dir)
                            .await
                            .map_err(super::path_error)?;
                        let mut next = prior.clone();
                        next.fresh = true;
                        next.moving_to = None;
                        next.revision += 1;
                        next.cwd = restored_cwd;
                        let provider = provider_id(scope.provider_kind)
                            .ok_or_else(TalosError::authorization_denied)?;
                        Some(NativeMove {
                            key: AcpBindingKey::from_context(provider, &scope),
                            expected,
                            candidate: next.encode()?,
                        })
                    }
                }
            };
            planned.push((row, native));
        }
        Ok(planned)
    }

    async fn apply_inventory_unbinds(
        &self,
        unbinds: &[(WorktreeBindingRow, Option<NativeMove>)],
    ) -> TalosResult<()> {
        for (row, native) in unbinds {
            self.store
                .unbind_with_native(&row.user_id, &row.session_id, native.as_ref())
                .await?;
        }
        Ok(())
    }

    async fn ensure_checkout_inactive(
        &self,
        checkout_root: &Path,
        requested: &Path,
    ) -> TalosResult<()> {
        let bindings = self.store.list_worktree_bindings().await?;
        if bindings.iter().any(|row| {
            row.active_turn
                && (row.binding.checkout_root == checkout_root
                    || row.binding.checkout_root == requested)
        }) {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Cannot remove a worktree while an active session is running.",
            ));
        }

        for active in self.store.active_worktree_contexts().await? {
            if let Some(dir) = active.working_directory.as_deref() {
                let resolved = tokio::fs::canonicalize(dir)
                    .await
                    .unwrap_or_else(|_| dir.to_path_buf());
                if resolved.starts_with(checkout_root)
                    || dir.starts_with(checkout_root)
                    || dir.starts_with(requested)
                {
                    return Err(TalosError::new(
                        ErrorCode::Conflict,
                        "Cannot remove a worktree while an active session is running.",
                    ));
                }
            }
        }
        Ok(())
    }

    fn inventory_scan_roots(&self) -> TalosResult<Vec<PathBuf>> {
        let mut roots = Vec::new();
        let default_root = self.default_worktree_root();
        let effective_root = self.effective_worktree_root()?;
        roots.push(effective_root.clone());
        if default_root != effective_root {
            roots.push(default_root);
        }
        Ok(roots)
    }

    async fn build_repo_inventory(
        &self,
        common: &Path,
        recorded_bindings: Option<&[WorktreeBindingRow]>,
        sessions_by_checkout: &HashMap<PathBuf, Vec<WorktreeInventorySession>>,
        active_contexts: &[agent_protocol::AgentContext],
    ) -> TalosResult<Option<WorktreeInventoryRepo>> {
        let mut discovered: BTreeMap<PathBuf, DiscoveredWorktree> = BTreeMap::new();
        let mut repo_root: Option<PathBuf> = None;

        if matches!(tokio::fs::try_exists(common).await, Ok(true)) {
            if let Ok(output) = git(
                common,
                &["--git-dir=.", "worktree", "list", "--porcelain", "-z"],
            )
            .await
            {
                let mut records = output.split("\0\0").filter(|record| !record.is_empty());
                if let Some(main_record) = records.next() {
                    if let Some(path) = main_record
                        .split('\0')
                        .find_map(|field| field.strip_prefix("worktree "))
                    {
                        repo_root = Some(
                            tokio::fs::canonicalize(path)
                                .await
                                .unwrap_or_else(|_| PathBuf::from(path)),
                        );
                    }
                }
                for record in records {
                    let fields: Vec<_> = record.split('\0').collect();
                    let Some(raw_path) = fields
                        .iter()
                        .find_map(|field| field.strip_prefix("worktree "))
                    else {
                        continue;
                    };
                    let raw = PathBuf::from(raw_path);
                    let Ok(exists) = tokio::fs::try_exists(&raw).await else {
                        continue;
                    };
                    let checkout = if exists {
                        tokio::fs::canonicalize(&raw).await.unwrap_or(raw)
                    } else {
                        raw
                    };
                    if exists {
                        let Ok(candidate) = linked_checkout(&checkout).await else {
                            continue;
                        };
                        if candidate.git_common_directory != common
                            || candidate.checkout_root != checkout
                        {
                            continue;
                        }
                    }
                    let branch = fields
                        .iter()
                        .find_map(|field| field.strip_prefix("branch "))
                        .map(|value| {
                            value
                                .strip_prefix("refs/heads/")
                                .unwrap_or(value)
                                .to_owned()
                        });
                    discovered.insert(
                        checkout.clone(),
                        DiscoveredWorktree {
                            checkout,
                            branch,
                            missing: !exists,
                        },
                    );
                }
            }
        }

        if let Some(rows) = recorded_bindings {
            for row in rows {
                let checkout = row.binding.checkout_root.clone();
                if !discovered.contains_key(&checkout) {
                    let Ok(exists) = tokio::fs::try_exists(&checkout).await else {
                        continue;
                    };
                    discovered.insert(
                        checkout.clone(),
                        DiscoveredWorktree {
                            checkout,
                            branch: None,
                            missing: !exists,
                        },
                    );
                }
            }
        }

        if discovered.is_empty() {
            return Ok(None);
        }

        let repo_root = repo_root.unwrap_or_else(|| {
            common
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| common.to_path_buf())
        });
        let repo_name = repo_root
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .unwrap_or("repository")
            .to_owned();

        let mut active_dirs = Vec::with_capacity(active_contexts.len());
        for ctx in active_contexts {
            if let Some(dir) = ctx.working_directory.as_deref() {
                let resolved = tokio::fs::canonicalize(dir)
                    .await
                    .unwrap_or_else(|_| dir.to_path_buf());
                active_dirs.push((dir.to_path_buf(), resolved));
            }
        }

        let mut items = Vec::with_capacity(discovered.len());
        for (_, entry) in discovered {
            let sessions = sessions_by_checkout
                .get(&entry.checkout)
                .cloned()
                .unwrap_or_default();
            let active_from_context = active_dirs.iter().any(|(raw, resolved)| {
                resolved.starts_with(&entry.checkout) || raw.starts_with(&entry.checkout)
            });
            let active = active_from_context || sessions.iter().any(|s| s.active_turn);
            let state = if entry.missing {
                WorktreeInventoryState::Missing
            } else if active {
                WorktreeInventoryState::Active
            } else {
                WorktreeInventoryState::Idle
            };
            let dirty = if entry.missing {
                false
            } else {
                removal::is_dirty(&entry.checkout).await
            };
            items.push(WorktreeInventoryItem {
                checkout: entry.checkout,
                branch: entry.branch,
                state,
                dirty,
                sessions,
            });
        }

        Ok(Some(WorktreeInventoryRepo {
            repo_root,
            repo_name,
            items,
        }))
    }
}
