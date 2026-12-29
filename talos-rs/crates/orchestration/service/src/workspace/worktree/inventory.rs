//! Computer-level worktree inventory and safe manual removal.
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::WorktreeBindingRow;
use talos_types::{
    WorktreeInventoryItem, WorktreeInventoryListResponse, WorktreeInventoryRemoveResponse,
    WorktreeInventoryRepo, WorktreeInventorySession, WorktreeInventoryState,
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
    ) -> TalosResult<WorktreeInventoryRemoveResponse> {
        if !checkout.is_absolute() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Select an absolute worktree checkout path.",
            ));
        }

        let _guard = self.execution_guard().await?;
        let exists = tokio::fs::try_exists(checkout).await.unwrap_or(false);
        let canonical = if exists {
            tokio::fs::canonicalize(checkout)
                .await
                .map_err(super::path_error)?
        } else {
            checkout.to_path_buf()
        };

        let bindings = self.store.list_worktree_bindings().await?;
        let matching_bindings: Vec<_> = bindings
            .iter()
            .filter(|row| {
                row.binding.checkout_root == canonical || row.binding.checkout_root == checkout
            })
            .collect();
        if matching_bindings.iter().any(|row| row.active_turn) {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Cannot remove a worktree while an active session is running.",
            ));
        }

        for active in self.store.active_worktree_contexts().await? {
            if active
                .working_directory
                .as_deref()
                .is_some_and(|path| path.starts_with(&canonical) || path.starts_with(checkout))
            {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Cannot remove a worktree while an active session is running.",
                ));
            }
        }

        if !exists {
            if matching_bindings.is_empty() {
                return Err(TalosError::new(
                    ErrorCode::ResourceNotFound,
                    "The selected worktree was not found.",
                ));
            }
            for row in &matching_bindings {
                let common = &row.binding.git_common_directory;
                if tokio::fs::try_exists(common).await.unwrap_or(false) {
                    let _ = git(common, &["--git-dir=.", "worktree", "prune"]).await;
                }
            }
            self.store
                .unbind_worktree_checkout(&checkout.to_string_lossy())
                .await?;
            if canonical != checkout {
                self.store
                    .unbind_worktree_checkout(&canonical.to_string_lossy())
                    .await?;
            }
            return Ok(WorktreeInventoryRemoveResponse {
                removed: true,
                checkout: canonical,
                branch: None,
            });
        }

        let binding = linked_checkout(&canonical).await?;
        let branch_raw = git(&binding.checkout_root, &["branch", "--show-current"]).await?;
        let branch = (!branch_raw.trim().is_empty()).then(|| branch_raw.trim().to_owned());

        removal::verify_clean_worktree(&binding.checkout_root).await?;
        if let Some(target_ref) = merged_into.map(str::trim).filter(|value| !value.is_empty()) {
            let expected_branch = branch.as_deref().unwrap_or("");
            removal::verify_merged_into(&binding.checkout_root, expected_branch, target_ref)
                .await?;
        }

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

        self.store.unbind_worktree_checkout(path.as_ref()).await?;
        if checkout != binding.checkout_root {
            self.store
                .unbind_worktree_checkout(&checkout.to_string_lossy())
                .await?;
        }

        Ok(WorktreeInventoryRemoveResponse {
            removed: true,
            checkout: binding.checkout_root,
            branch,
        })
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

        if tokio::fs::try_exists(common).await.unwrap_or(false) {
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
                    let exists = tokio::fs::try_exists(&raw).await.unwrap_or(false);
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
                discovered.entry(checkout.clone()).or_insert_with(|| {
                    let missing = !checkout.exists();
                    DiscoveredWorktree {
                        checkout,
                        branch: None,
                        missing,
                    }
                });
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

        let mut items = Vec::with_capacity(discovered.len());
        for (_, entry) in discovered {
            let sessions = sessions_by_checkout
                .get(&entry.checkout)
                .cloned()
                .unwrap_or_default();
            let active_from_context = active_contexts.iter().any(|ctx| {
                ctx.working_directory
                    .as_deref()
                    .is_some_and(|dir| dir.starts_with(&entry.checkout))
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

async fn discover_common_dirs_under(root: &Path, common_dirs: &mut BTreeSet<PathBuf>) {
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
