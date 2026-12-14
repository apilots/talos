//! Worker-owned Git operations. All entrypoints share this exact state and lock.
use super::worktree::{git, git_identity, linked_checkout, placement};
use agent_protocol::WorktreeUpdateStream;
use futures_util::stream::BoxStream;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use talos_agent_store::{WorkerExecutionStore, WorktreeOperationRecord, WorktreeRemoval};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::*;
use tokio::sync::{mpsc, Mutex};

#[path = "worktree_land.rs"]
mod land;
#[path = "worktree_service_remove.rs"]
mod removal;

#[derive(Clone)]
pub struct WorkerWorktreeService {
    store: Arc<WorkerExecutionStore>,
    home: PathBuf,
    mutation: Arc<Mutex<()>>,
}

impl WorkerWorktreeService {
    pub fn new(store: Arc<WorkerExecutionStore>, home: PathBuf) -> Self {
        Self {
            store,
            home,
            mutation: Arc::new(Mutex::new(())),
        }
    }

    /// Admission holds this guard only until its Worker facts commit.
    pub async fn execution_guard(&self) -> TalosResult<talos_fs::FileLock> {
        // Queue local contenders before entering the blocking pool.
        let slot = self.mutation.clone().lock_owned().await;
        let store = self.store.clone();
        tokio::task::spawn_blocking(move || {
            let _slot = slot;
            store.lock_worktree_mutations()
        })
        .await
        .map_err(|error| TalosError::internal_with_source("Acquire Worker worktree lock.", error))?
    }

    /// Called under the admission guard, before the invocation can start tools.
    pub async fn prepare_admission(
        &self,
        context: &agent_protocol::AgentContext,
    ) -> TalosResult<()> {
        let user = &context.session.workspace.user_id;
        let has_binding = match &context.tree_identity {
            SessionTreeIdentity::Primary => self
                .binding(user, &context.session.session_id)
                .await?
                .is_some(),
            SessionTreeIdentity::Subagent {
                tree_root_session_id,
                ..
            } => {
                self.binding(user, &context.session.session_id)
                    .await?
                    .is_some()
                    || self.binding(user, tree_root_session_id).await?.is_some()
            }
        };
        if has_binding {
            return Ok(());
        }
        if matches!(context.tree_identity, SessionTreeIdentity::Primary) {
            let owner = &context.session.session_id;
            if let Some(directory) = &context.working_directory {
                let checkout = super::worktree::inspect(directory).await?.checkout;
                if let Some(checkout) = checkout {
                    let root = PathBuf::from(checkout.checkout_root);
                    if tokio::fs::metadata(root.join(".git"))
                        .await
                        .is_ok_and(|metadata| metadata.is_file())
                    {
                        let binding = linked_checkout(&root).await?;
                        self.ensure_available(&root, Some(owner)).await?;
                        self.store.claim_worktree(user, owner, &binding).await?;
                    }
                }
            }
        }
        Ok(())
    }

    async fn authorize(&self, user: &str, request: &WorktreeRequest) -> TalosResult<()> {
        if self.store.is_retired(&request.session_id).await? {
            return Err(TalosError::new(
                ErrorCode::SessionNotFound,
                "This Session has been retired.",
            ));
        }
        let scope = self.store.session_scope(&request.session_id).await?;
        if let Some(scope) = scope {
            if scope.workspace.user_id != user {
                return Err(TalosError::authorization_denied());
            }
            let state = self.store.execution_state(&scope).await?;
            match &request.caller {
                Some(caller)
                    if caller.session_id == request.session_id
                        && caller.agent_id == scope.agent_id
                        && state
                            .as_ref()
                            .and_then(|state| state.active_turn.as_ref())
                            .is_some_and(|turn| turn.turn_id == caller.turn_id) => {}
                None if matches!(
                    request.command,
                    WorktreeCommand::Read
                        | WorktreeCommand::Verify
                        | WorktreeCommand::List
                        | WorktreeCommand::Land { .. }
                        | WorktreeCommand::Remove { .. }
                ) || state
                    .as_ref()
                    .is_none_or(|state| state.active_turn.is_none()) => {}
                _ => {
                    return Err(TalosError::new(
                        ErrorCode::ActiveTurnRunning,
                        "The worktree caller does not own the current Turn.",
                    ))
                }
            }
        } else if request.caller.is_some() {
            return Err(TalosError::authorization_denied());
        }
        match &request.command {
            WorktreeCommand::Read | WorktreeCommand::Verify | WorktreeCommand::List => {}
            WorktreeCommand::Place { .. } => {
                for active in self.store.active_worktree_contexts().await? {
                    match active.tree_identity {
                        SessionTreeIdentity::Subagent {
                            tree_root_session_id,
                            ..
                        } if tree_root_session_id == request.session_id
                            || active.session.session_id == request.session_id =>
                        {
                            return Err(TalosError::new(
                                ErrorCode::ActiveTurnRunning,
                                "Worktree mutation requires the primary Session and finished child Turns.",
                            ));
                        }
                        SessionTreeIdentity::Primary | SessionTreeIdentity::Subagent { .. } => {}
                    }
                }
            }
            WorktreeCommand::Land { .. } | WorktreeCommand::Remove { .. } => {
                land::authorize_land_or_remove(&self.store, user, request).await?;
            }
        }
        self.store
            .worktree_binding(user, &request.session_id)
            .await?;
        Ok(())
    }

    async fn run(
        &self,
        user: &str,
        request: WorktreeRequest,
        updates: &mpsc::Sender<TalosResult<WorktreeUpdate>>,
    ) -> TalosResult<()> {
        let _mutation = if matches!(
            request.command,
            WorktreeCommand::Read | WorktreeCommand::Verify | WorktreeCommand::List
        ) {
            None
        } else {
            Some(self.execution_guard().await?)
        };
        self.authorize(user, &request).await?;
        let binding = if matches!(request.command, WorktreeCommand::Read) {
            self.store
                .worktree_binding(user, &request.session_id)
                .await?
        } else {
            self.binding(user, &request.session_id).await?
        };
        let directory = binding
            .as_ref()
            .map(|binding| binding.checkout_root.clone())
            .or(request.directory.clone());
        if matches!(
            request.command,
            WorktreeCommand::Read | WorktreeCommand::Verify
        ) {
            send(
                updates,
                WorktreeUpdate::Completed(WorktreeResult {
                    binding,
                    worktrees: vec![],
                    land: None,
                }),
            )
            .await?;
            return Ok(());
        }
        let directory = directory.ok_or_else(|| {
            TalosError::new(ErrorCode::InvalidRequest, "Select a Git working directory.")
        })?;
        if matches!(request.command, WorktreeCommand::List) {
            let directory = git_identity(&directory).await?.checkout_root;
            let entries = self.list(&directory).await?;
            send(
                updates,
                WorktreeUpdate::Completed(WorktreeResult {
                    binding,
                    worktrees: entries,
                    land: None,
                }),
            )
            .await?;
            return Ok(());
        }
        if request.operation_id.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "A worktree operation identity is required.",
            ));
        }
        let existing = self.store.worktree_operation(user, &request).await?;
        let record = match existing {
            Some(record) => {
                let removed_source = record
                    .removal
                    .as_ref()
                    .is_some_and(|removal| removal.binding.checkout_root == directory)
                    && !tokio::fs::try_exists(&directory).await.map_err(|error| {
                        TalosError::internal_with_source("Inspect worktree source.", error)
                    })?;
                if !removed_source
                    && git_identity(&directory).await?.git_common_directory
                        != record.source.git_common_directory
                {
                    return Err(TalosError::new(
                        ErrorCode::IdempotencyConflict,
                        "The worktree operation belongs to another repository.",
                    ));
                }
                let mut started = record.notice.clone();
                started.status = GitPlacementStatus::Started;
                send(updates, WorktreeUpdate::Notice(started)).await?;
                if !matches!(record.notice.status, GitPlacementStatus::Started) {
                    send(updates, WorktreeUpdate::Notice(record.notice.clone())).await?;
                }
                if let Some(result) = &record.result {
                    send(updates, WorktreeUpdate::Completed(result.clone())).await?;
                    return Ok(());
                }
                if let GitPlacementStatus::Failed { error } = &record.notice.status {
                    return Err(error.clone().into());
                }
                record
            }
            None => {
                let source = git_identity(&directory).await?;
                let action = match &request.command {
                    WorktreeCommand::Place {
                        placement: GitPlacement::CheckoutBranch { .. },
                    } => GitPlacementAction::Checkout,
                    WorktreeCommand::Place {
                        placement: GitPlacement::CreateBranch { .. },
                    } => GitPlacementAction::Branch,
                    WorktreeCommand::Place {
                        placement: GitPlacement::CreateWorktree { .. },
                    } => GitPlacementAction::Worktree,
                    WorktreeCommand::Place {
                        placement: GitPlacement::BindWorktree { .. },
                    } => GitPlacementAction::Bind,
                    WorktreeCommand::Remove { .. } => GitPlacementAction::Remove,
                    WorktreeCommand::Land { .. } => GitPlacementAction::Worktree,
                    WorktreeCommand::Read | WorktreeCommand::Verify | WorktreeCommand::List => {
                        unreachable!()
                    }
                };
                let removal = if let WorktreeCommand::Remove { checkout, .. } = &request.command {
                    let target = linked_checkout(checkout).await?;
                    if target.git_common_directory != source.git_common_directory {
                        return Err(TalosError::authorization_denied());
                    }
                    let branch = git(&target.checkout_root, &["branch", "--show-current"])
                        .await?
                        .trim()
                        .into();
                    Some(WorktreeRemoval {
                        binding: target,
                        branch,
                    })
                } else {
                    None
                };
                let record = WorktreeOperationRecord {
                    source,
                    removal,
                    git_operation_id: uuid::Uuid::new_v4().to_string(),
                    notice: GitPlacementNotice {
                        operation_id: request.operation_id.clone(),
                        action,
                        status: GitPlacementStatus::Started,
                    },
                    result: None,
                };
                self.store
                    .begin_worktree_operation(user, &request, &record)
                    .await?;
                send(updates, WorktreeUpdate::Notice(record.notice.clone())).await?;
                record
            }
        };
        let operation_id = uuid::Uuid::parse_str(&record.git_operation_id).map_err(|error| {
            TalosError::internal_with_source("Read worktree operation identity.", error)
        })?;
        let mut notice = record.notice.clone();
        let action = notice.action;
        let directory = &record.source.checkout_root;
        let applied = self.apply(user, &request, &record, operation_id).await;
        notice.status = match &applied {
            Ok(result) => GitPlacementStatus::Succeeded {
                branch: if action == GitPlacementAction::Remove {
                    String::new()
                } else {
                    git(
                        result
                            .binding
                            .as_ref()
                            .map_or(directory.as_path(), |binding| {
                                binding.checkout_root.as_path()
                            }),
                        &["branch", "--show-current"],
                    )
                    .await?
                    .trim()
                    .into()
                },
                checkout: result
                    .binding
                    .as_ref()
                    .map(|binding| binding.checkout_root.to_string_lossy().into_owned()),
            },
            Err(error) => GitPlacementStatus::Failed {
                error: error.to_api_error(),
            },
        };
        self.store
            .finish_worktree_operation(user, &request, &notice, applied.as_ref().ok())
            .await?;
        send(updates, WorktreeUpdate::Notice(notice)).await?;
        send(updates, WorktreeUpdate::Completed(applied?)).await
    }

    async fn apply(
        &self,
        user: &str,
        request: &WorktreeRequest,
        record: &WorktreeOperationRecord,
        id: uuid::Uuid,
    ) -> TalosResult<WorktreeResult> {
        let source = &record.source;
        let directory = &source.checkout_root;
        let (binding, land) = match &request.command {
            WorktreeCommand::Place {
                placement: operation,
            } => {
                let target = match operation {
                    GitPlacement::BindWorktree { checkout } => {
                        Some(linked_checkout(checkout).await?.checkout_root)
                    }
                    GitPlacement::CreateWorktree { .. } => {
                        Some(self.home.join("worktrees").join(id.simple().to_string()))
                    }
                    GitPlacement::CheckoutBranch { .. } | GitPlacement::CreateBranch { .. } => {
                        Some(source.checkout_root.clone())
                    }
                };
                if let Some(target) = target {
                    self.ensure_available(&target, Some(&request.session_id))
                        .await?;
                }
                let result = placement::place(
                    &self.home,
                    directory,
                    Some(&source.git_common_directory),
                    id,
                    operation.clone(),
                )
                .await?;
                let binding = if matches!(
                    operation,
                    GitPlacement::CreateWorktree { .. } | GitPlacement::BindWorktree { .. }
                ) {
                    Some(result)
                } else {
                    self.store
                        .worktree_binding(user, &request.session_id)
                        .await?
                };
                (binding, None)
            }
            WorktreeCommand::Remove {
                delete_branch,
                target_rev,
                force_discard,
                ..
            } => {
                let target = record
                    .removal
                    .as_ref()
                    .ok_or_else(|| TalosError::internal("The removal target is missing."))?;
                let owner = self
                    .store
                    .worktree_owner(&target.binding.checkout_root.to_string_lossy())
                    .await?;
                land::ensure_removable(
                    &self.store,
                    user,
                    &request.session_id,
                    owner.as_deref(),
                    target_rev.is_some() || *force_discard,
                )
                .await?;
                if let (Some(rev), false) = (target_rev.as_deref(), *force_discard) {
                    land::ensure_landed_before_remove(&target.binding.checkout_root, rev).await?;
                }
                removal::remove(
                    &source.git_common_directory,
                    target,
                    /*delete_branch*/ *delete_branch,
                    /*force_discard*/ *force_discard,
                )
                .await?;
                if let Some(owner_session_id) = owner {
                    self.store.release_worktree(&owner_session_id).await?;
                }
                let binding = self
                    .store
                    .worktree_binding(user, &request.session_id)
                    .await?;
                (binding, None)
            }
            WorktreeCommand::Land {
                checkout,
                target_branch_or_rev,
            } => {
                let land_result =
                    land::land(source, checkout, target_branch_or_rev.as_deref()).await?;
                let binding = self
                    .store
                    .worktree_binding(user, &request.session_id)
                    .await?;
                (binding, Some(land_result))
            }
            WorktreeCommand::Read | WorktreeCommand::Verify | WorktreeCommand::List => {
                unreachable!()
            }
        };
        Ok(WorktreeResult {
            binding,
            worktrees: vec![],
            land,
        })
    }

    async fn binding(
        &self,
        user: &str,
        session: &str,
    ) -> TalosResult<Option<SessionWorktreeBinding>> {
        let binding = self.store.worktree_binding(user, session).await?;
        if let Some(binding) = &binding {
            if linked_checkout(&binding.checkout_root).await? != *binding {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "The Session worktree no longer matches its saved checkout.",
                ));
            }
        }
        Ok(binding)
    }

    async fn ensure_available(&self, checkout: &Path, session_id: Option<&str>) -> TalosResult<()> {
        if self
            .store
            .worktree_owner(&checkout.to_string_lossy())
            .await?
            .is_some_and(|owner| Some(owner.as_str()) != session_id)
        {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Another Session already owns this worktree.",
            ));
        }
        Ok(())
    }

    async fn list(&self, directory: &Path) -> TalosResult<Vec<WorktreeEntry>> {
        let output = git(directory, &["worktree", "list", "--porcelain", "-z"]).await?;
        let mut entries = Vec::new();
        for record in output.split("\0\0").filter(|record| !record.is_empty()) {
            let fields: Vec<_> = record.split('\0').collect();
            let checkout = fields
                .iter()
                .find_map(|field| field.strip_prefix("worktree "))
                .ok_or_else(|| TalosError::internal("Git did not return a worktree path."))?;
            let checkout = tokio::fs::canonicalize(checkout).await.map_err(|error| {
                TalosError::internal_with_source("Resolve worktree path.", error)
            })?;
            entries.push(WorktreeEntry {
                session_id: self
                    .store
                    .worktree_owner(&checkout.to_string_lossy())
                    .await?,
                checkout,
                branch: fields
                    .iter()
                    .find_map(|field| field.strip_prefix("branch "))
                    .map(str::to_owned),
            });
        }
        Ok(entries)
    }
}

impl WorkerWorktreeService {
    pub fn execute(&self, user_id: String, request: WorktreeRequest) -> WorktreeUpdateStream {
        let (sender, receiver) = mpsc::channel(4);
        let owner = self.clone();
        tokio::spawn(async move {
            if let Err(error) = owner.run(&user_id, request, &sender).await {
                let _ = sender.send(Err(error)).await;
            }
        });
        Box::pin(futures_util::stream::unfold(
            receiver,
            |mut receiver| async move { receiver.recv().await.map(|update| (update, receiver)) },
        )) as BoxStream<'static, _>
    }
    pub async fn current_checkout(
        &self,
        user_id: &str,
        session_id: &str,
    ) -> TalosResult<Option<PathBuf>> {
        Ok(self
            .store
            .worktree_binding(user_id, session_id)
            .await?
            .map(|binding| binding.checkout_root))
    }
}

async fn send(
    updates: &mpsc::Sender<TalosResult<WorktreeUpdate>>,
    update: WorktreeUpdate,
) -> TalosResult<()> {
    updates
        .send(Ok(update))
        .await
        .map_err(|_| TalosError::new(ErrorCode::Cancelled, "Worktree observation was closed."))
}

#[cfg(test)]
#[path = "worktree_service_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "worktree_land_tests.rs"]
mod land_tests;
