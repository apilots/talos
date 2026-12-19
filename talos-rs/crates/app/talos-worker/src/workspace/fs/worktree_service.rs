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

#[path = "worktree_naming.rs"]
mod naming;
#[path = "worktree_service_remove.rs"]
mod removal;

#[derive(Clone)]
pub struct WorkerWorktreeService {
    store: Arc<WorkerExecutionStore>,
    home: PathBuf,
    mutation: Arc<Mutex<()>>,
    naming: Option<Arc<naming::Generator>>,
}

impl WorkerWorktreeService {
    pub fn new(store: Arc<WorkerExecutionStore>, home: PathBuf) -> Self {
        Self {
            store,
            home,
            mutation: Arc::new(Mutex::new(())),
            naming: None,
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
        let owner = match &context.tree_identity {
            SessionTreeIdentity::Primary => &context.session.session_id,
            SessionTreeIdentity::Subagent {
                tree_root_session_id,
                ..
            } => tree_root_session_id,
        };
        let user = &context.session.workspace.user_id;
        // Chat must remain available to repair a stale binding. Validate the
        // checkout only when an operation actually needs it.
        if self.current_checkout(user, owner).await?.is_some() {
            return Ok(());
        }
        if matches!(context.tree_identity, SessionTreeIdentity::Primary) {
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
                    WorktreeCommand::Read | WorktreeCommand::Verify | WorktreeCommand::List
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
        if !matches!(
            request.command,
            WorktreeCommand::Read | WorktreeCommand::Verify | WorktreeCommand::List
        ) {
            for active in self.store.active_worktree_contexts().await? {
                match active.tree_identity {
                    SessionTreeIdentity::Subagent {
                        tree_root_session_id,
                        ..
                    } if tree_root_session_id == request.session_id
                        || active.session.session_id == request.session_id =>
                    {
                        return Err(TalosError::new(ErrorCode::ActiveTurnRunning,
                            "Worktree mutation requires the primary Session and finished child Turns."));
                    }
                    SessionTreeIdentity::Primary | SessionTreeIdentity::Subagent { .. } => {}
                }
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
        mut request: WorktreeRequest,
        updates: &mpsc::Sender<TalosResult<WorktreeUpdate>>,
    ) -> TalosResult<()> {
        // Model I/O precedes the global lock. Recheck authorization and receipts
        // below: another delivery may have allocated the name in the meantime.
        let suggested = self.suggest_branch(user, &mut request).await?;
        let _mutation = if matches!(
            request.command,
            WorktreeCommand::Read | WorktreeCommand::Verify | WorktreeCommand::List
        ) {
            None
        } else {
            Some(self.execution_guard().await?)
        };
        self.authorize(user, &request).await?;
        if matches!(request.command, WorktreeCommand::Unbind) {
            self.store
                .unbind_worktree(user, &request.session_id)
                .await?;
            return send(
                updates,
                WorktreeUpdate::Completed(WorktreeResult {
                    binding: None,
                    unavailable: false,
                    worktrees: vec![],
                }),
            )
            .await;
        }
        let binding = self
            .store
            .worktree_binding(user, &request.session_id)
            .await?;
        if matches!(
            request.command,
            WorktreeCommand::Read | WorktreeCommand::Verify | WorktreeCommand::List
        ) {
            let check = Self::validate(binding.as_ref()).await;
            let unavailable = check.is_err();
            if matches!(request.command, WorktreeCommand::Verify) {
                check?;
            }
            let worktrees = if matches!(request.command, WorktreeCommand::List) {
                let common = match &binding {
                    Some(saved) => saved.git_common_directory.clone(),
                    None => {
                        git_identity(required_directory(&request)?)
                            .await?
                            .git_common_directory
                    }
                };
                self.list(&common).await?
            } else {
                vec![]
            };
            return send(
                updates,
                WorktreeUpdate::Completed(WorktreeResult {
                    binding,
                    unavailable,
                    worktrees,
                }),
            )
            .await;
        }
        // A rebind is authorized by the stored repository, not by the stale path
        // or a replacement directory supplied by the caller.
        let directory = match (&binding, &request.command) {
            (
                Some(_),
                WorktreeCommand::Place {
                    placement: GitPlacement::BindWorktree { checkout },
                },
            ) => checkout.clone(),
            (Some(saved), _) => {
                Self::validate(Some(saved)).await?;
                saved.checkout_root.clone()
            }
            (None, _) => required_directory(&request)?.to_owned(),
        };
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
                if binding.as_ref().is_some_and(|saved| {
                    saved.git_common_directory != record.source.git_common_directory
                }) || (!removed_source
                    && git_identity(&directory).await?.git_common_directory
                        != record.source.git_common_directory)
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
                if binding
                    .as_ref()
                    .is_some_and(|saved| saved.git_common_directory != source.git_common_directory)
                {
                    return Err(TalosError::authorization_denied());
                }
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
                    WorktreeCommand::Read
                    | WorktreeCommand::Verify
                    | WorktreeCommand::List
                    | WorktreeCommand::Unbind => {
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
                let git_operation_id = match &request.command {
                    WorktreeCommand::Place {
                        placement: GitPlacement::CreateWorktree { branch_name, .. },
                    } => {
                        placement::target::allocate(
                            &self.home,
                            &source.checkout_root,
                            branch_name.as_deref().or(suggested.as_deref()),
                            &self.store,
                        )
                        .await?
                    }
                    _ => uuid::Uuid::new_v4().to_string(),
                };
                let record = WorktreeOperationRecord {
                    source,
                    removal,
                    git_operation_id,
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
        let mut notice = record.notice.clone();
        let action = notice.action;
        let directory = &record.source.checkout_root;
        let applied = self.apply(user, &request, &record).await;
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
    ) -> TalosResult<WorktreeResult> {
        let source = &record.source;
        let directory = &source.checkout_root;
        let binding = match &request.command {
            WorktreeCommand::Place {
                placement: operation,
            } => {
                let target = match operation {
                    GitPlacement::BindWorktree { checkout } => {
                        linked_checkout(checkout).await?.checkout_root
                    }
                    GitPlacement::CreateWorktree { .. } => {
                        placement::target::checkout(&self.home, directory, &record.git_operation_id)
                            .await?
                    }
                    GitPlacement::CheckoutBranch { .. } | GitPlacement::CreateBranch { .. } => {
                        source.checkout_root.clone()
                    }
                };
                self.ensure_available(&target, Some(&request.session_id))
                    .await?;
                let result = placement::place(
                    &target,
                    directory,
                    Some(&source.git_common_directory),
                    &record.git_operation_id,
                    operation.clone(),
                )
                .await?;
                if matches!(
                    operation,
                    GitPlacement::CreateWorktree { .. } | GitPlacement::BindWorktree { .. }
                ) {
                    Some(result)
                } else {
                    self.store
                        .worktree_binding(user, &request.session_id)
                        .await?
                }
            }
            WorktreeCommand::Remove { delete_branch, .. } => {
                let target = record
                    .removal
                    .as_ref()
                    .ok_or_else(|| TalosError::internal("The removal target is missing."))?;
                self.ensure_available(&target.binding.checkout_root, None)
                    .await?;
                removal::remove(
                    &source.git_common_directory,
                    target,
                    /*delete_branch*/ *delete_branch,
                )
                .await?;
                self.store
                    .worktree_binding(user, &request.session_id)
                    .await?
            }
            WorktreeCommand::Read
            | WorktreeCommand::Verify
            | WorktreeCommand::List
            | WorktreeCommand::Unbind => {
                unreachable!()
            }
        };
        Ok(WorktreeResult {
            binding,
            unavailable: false,
            worktrees: vec![],
        })
    }

    async fn validate(binding: Option<&SessionWorktreeBinding>) -> TalosResult<()> {
        let Some(saved) = binding else {
            return Ok(());
        };
        if linked_checkout(&saved.checkout_root).await? != *saved {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "The Session worktree no longer matches its saved checkout.",
            ));
        }
        Ok(())
    }

    async fn binding(
        &self,
        user_id: &str,
        session_id: &str,
    ) -> TalosResult<Option<SessionWorktreeBinding>> {
        let binding = self.store.worktree_binding(user_id, session_id).await?;
        if let Some(saved) = &binding {
            Self::validate(Some(saved)).await.map_err(|_| TalosError::new(ErrorCode::Conflict, format!(
                "The Session worktree at {} is unavailable. Restore access, rebind or unbind the worktree.",
                saved.checkout_root.display()
            )))?;
        }
        Ok(binding)
    }

    pub async fn checked_checkout(
        &self,
        user_id: &str,
        session_id: &str,
    ) -> TalosResult<Option<PathBuf>> {
        // Subagents inherit the root Session's checkout at turn startup and
        // must validate that same binding before dispatching a tool.
        let identity = self.store.tree_identity(session_id).await?;
        let owner = match &identity {
            SessionTreeIdentity::Primary => session_id,
            SessionTreeIdentity::Subagent {
                tree_root_session_id,
                ..
            } => tree_root_session_id,
        };
        Ok(self
            .binding(user_id, owner)
            .await?
            .map(|saved| saved.checkout_root))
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
            // Git also reports the main checkout and prunable registrations.
            let Ok(candidate) = linked_checkout(Path::new(checkout)).await else {
                continue;
            };
            if candidate.git_common_directory != directory
                || candidate.checkout_root != Path::new(checkout)
            {
                continue;
            }
            let checkout = candidate.checkout_root;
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

fn required_directory(request: &WorktreeRequest) -> TalosResult<&Path> {
    request.directory.as_deref().ok_or_else(|| {
        TalosError::new(ErrorCode::InvalidRequest, "Select a Git working directory.")
    })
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
