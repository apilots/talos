//! Execution-owned Git operations. All entrypoints share this exact state and lock.
use super::{git, git_identity, linked_checkout, naming, placement, remove as removal};
use agent_protocol::WorktreeUpdateStream;
use futures_util::stream::BoxStream;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::{SqliteExecutionStore, WorktreeOperationRecord, WorktreeRemoval};
use talos_types::*;
use tokio::sync::{mpsc, Mutex};

fn is_read_only(command: &WorktreeCommand) -> bool {
    matches!(
        command,
        WorktreeCommand::Read | WorktreeCommand::Verify | WorktreeCommand::List
    )
}

#[derive(Clone)]
pub struct WorktreeService {
    pub(super) store: Arc<SqliteExecutionStore>,
    home: PathBuf,
    mutation: Arc<Mutex<()>>,
    pub(super) naming: Option<Arc<naming::Generator>>,
    directory_change_check: Option<crate::workspace::worktree::DirectoryChangeCheck>,
}

impl WorktreeService {
    pub fn new(store: Arc<SqliteExecutionStore>, home: PathBuf) -> Self {
        Self {
            store,
            home,
            mutation: Arc::new(Mutex::new(())),
            naming: None,
            directory_change_check: None,
        }
    }

    /// Inject a Session directory-change permission check at application assembly time.
    #[must_use]
    pub fn with_directory_change_check(
        mut self,
        check: crate::workspace::worktree::DirectoryChangeCheck,
    ) -> Self {
        self.directory_change_check = Some(check);
        self
    }

    pub(crate) fn directory_change_check(
        &self,
    ) -> Option<&crate::workspace::worktree::DirectoryChangeCheck> {
        self.directory_change_check.as_ref()
    }

    pub(crate) fn is_directory_changing(command: &WorktreeCommand) -> bool {
        matches!(
            command,
            WorktreeCommand::Unbind
                | WorktreeCommand::Place {
                    placement: GitPlacement::BindWorktree { .. }
                        | GitPlacement::CreateWorktree { .. },
                }
        )
    }

    /// Admission holds this guard only until its execution facts commit.
    pub async fn execution_guard(&self) -> TalosResult<talos_fs::FileLock> {
        // Queue local contenders before entering the blocking pool.
        let slot = self.mutation.clone().lock_owned().await;
        let store = self.store.clone();
        tokio::task::spawn_blocking(move || {
            let _slot = slot;
            store.lock_worktree_mutations()
        })
        .await
        .map_err(|error| TalosError::internal_with_source("Acquire worktree lock.", error))?
    }

    /// Called under the admission guard, before the invocation can start tools.
    pub async fn prepare_admission(
        &self,
        context: &agent_protocol::AgentContext,
        provider: AgentProviderKind,
    ) -> TalosResult<()> {
        let owner = checkout_owner(&context.tree_identity, &context.session.session_id);
        let user = &context.session.workspace.user_id;
        if let Some(binding) = self.store.worktree_binding(user, owner).await? {
            // Kernel can chat and repair without a checkout. External agents
            // start directly in the supplied working directory.
            if provider != AgentProviderKind::Kernel {
                Self::validate(Some(&binding)).await?;
                if context.working_directory.as_ref() != Some(&binding.checkout_root) {
                    return Err(TalosError::new(
                        ErrorCode::Conflict,
                        "The Session worktree changed. Retry with the current checkout.",
                    ));
                }
            }
            return Ok(());
        }
        if matches!(context.tree_identity, SessionTreeIdentity::Primary) {
            if let Some(directory) = &context.working_directory {
                let checkout = super::inspect(directory).await?.checkout;
                if let Some(checkout) = checkout {
                    let root = PathBuf::from(checkout.checkout_root);
                    if tokio::fs::metadata(root.join(".git"))
                        .await
                        .is_ok_and(|metadata| metadata.is_file())
                    {
                        let binding = linked_checkout(&root).await?;
                        // A binding overrides the project directory for the prompt, tools and
                        // preview. A nested project uses the checkout without selecting its root.
                        if tokio::fs::canonicalize(directory)
                            .await
                            .map_err(super::path_error)?
                            == root
                        {
                            self.ensure_available(&root, Some(owner)).await?;
                            self.store.claim_worktree(user, owner, &binding).await?;
                        } else {
                            self.ensure_not_owned(&root, Some(owner)).await?;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) async fn authorize(
        &self,
        user: &str,
        request: &WorktreeRequest,
    ) -> TalosResult<Option<SessionWorktreeBinding>> {
        let read_only = is_read_only(&request.command);
        if self.store.is_retired(&request.session_id).await? {
            return Err(TalosError::new(
                ErrorCode::SessionNotFound,
                "This Session has been retired.",
            ));
        }
        let scope = self.store.session_scope(&request.session_id).await?;
        let binding = self
            .store
            .worktree_binding(user, &request.session_id)
            .await?;
        if let Some(scope) = scope {
            if scope.workspace.user_id != user {
                return Err(TalosError::authorization_denied());
            }
            let state = self.store.execution_state(&scope).await?;
            match &request.caller {
                Some(caller)
                    if caller.session_id == request.session_id
                        && caller.provider_kind == scope.provider_kind
                        && caller.bound_agent_id == scope.bound_agent_id
                        && state
                            .as_ref()
                            .and_then(|state| state.active_turn.as_ref())
                            .is_some_and(|turn| turn.turn_id == caller.turn_id) => {}
                None if read_only
                    || state
                        .as_ref()
                        .is_none_or(|state| state.active_turn.is_none()) => {}
                _ => {
                    return Err(TalosError::new(
                        ErrorCode::ActiveTurnRunning,
                        "The worktree caller does not own the current Turn.",
                    ))
                }
            }
            if Self::is_directory_changing(&request.command) {
                match &self.directory_change_check {
                    None => {
                        if scope.provider_kind != AgentProviderKind::Kernel {
                            return Err(TalosError::new(
                                ErrorCode::ServiceUnavailable,
                                "Directory change validation is unavailable for this Agent Provider.",
                            ));
                        }
                    }
                    Some(check) => {
                        let target = self
                            .resolve_directory_change_target(
                                user,
                                request,
                                &scope,
                                binding.as_ref(),
                            )
                            .await?;
                        check(scope.clone(), target).await?;
                    }
                }
            }
        } else if request.caller.is_some() {
            return Err(TalosError::authorization_denied());
        }
        if !read_only {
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
        Ok(binding)
    }

    async fn resolve_directory_change_target(
        &self,
        user: &str,
        request: &WorktreeRequest,
        scope: &agent_protocol::AgentSessionContext,
        binding: Option<&SessionWorktreeBinding>,
    ) -> TalosResult<Option<PathBuf>> {
        match &request.command {
            WorktreeCommand::Unbind => {
                if let Some(dir) = &request.directory {
                    Ok(Some(
                        super::target::canonicalize_existing_ancestor(dir).await?,
                    ))
                } else if !scope.workspace.root.as_os_str().is_empty() {
                    Ok(Some(
                        super::target::canonicalize_existing_ancestor(&scope.workspace.root)
                            .await?,
                    ))
                } else {
                    Ok(None)
                }
            }
            WorktreeCommand::Place {
                placement: GitPlacement::BindWorktree { checkout },
            } => Ok(Some(linked_checkout(checkout).await?.checkout_root)),
            WorktreeCommand::Place {
                placement: GitPlacement::CreateWorktree { branch_name, .. },
            } => {
                if !request.operation_id.trim().is_empty() {
                    if let Some(record) = self.store.worktree_operation(user, request).await? {
                        if let Some(committed) =
                            record.result.as_ref().and_then(|res| res.binding.as_ref())
                        {
                            return Ok(Some(committed.checkout_root.clone()));
                        }
                    }
                }
                let repo = match binding {
                    Some(saved) => {
                        Self::validate(Some(saved)).await?;
                        saved.checkout_root.as_path()
                    }
                    None => required_directory(request)?,
                };
                let candidate = super::target::preview_checkout(
                    &self.home,
                    repo,
                    branch_name.as_deref(),
                    &self.store,
                )
                .await?;
                Ok(Some(candidate))
            }
            _ => unreachable!("only directory-changing commands resolve a target"),
        }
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
        let _guard = if is_read_only(&request.command) {
            None
        } else {
            Some(self.execution_guard().await?)
        };
        let binding = self.authorize(user, &request).await?;
        let result = match &request.command {
            WorktreeCommand::Read | WorktreeCommand::Verify | WorktreeCommand::List => {
                let check = Self::validate(binding.as_ref()).await;
                let unavailable = check.is_err();
                if matches!(request.command, WorktreeCommand::Verify) {
                    check?;
                }
                let worktrees = if matches!(request.command, WorktreeCommand::List) {
                    self.list_for_session(&request, binding.as_ref(), unavailable)
                        .await?
                } else {
                    vec![]
                };
                WorktreeResult {
                    binding,
                    unavailable,
                    worktrees,
                }
            }
            WorktreeCommand::Unbind => {
                self.store
                    .unbind_worktree(user, &request.session_id)
                    .await?;
                WorktreeResult {
                    binding: None,
                    unavailable: false,
                    worktrees: vec![],
                }
            }
            WorktreeCommand::Place { .. } | WorktreeCommand::Remove { .. } => {
                self.run_mutation(user, &request, binding, suggested.as_deref(), updates)
                    .await?
            }
        };
        send(updates, WorktreeUpdate::Completed(result)).await
    }

    async fn list_for_session(
        &self,
        request: &WorktreeRequest,
        binding: Option<&SessionWorktreeBinding>,
        unavailable: bool,
    ) -> TalosResult<Vec<WorktreeEntry>> {
        let common = match binding {
            Some(saved) => saved.git_common_directory.clone(),
            None => {
                git_identity(required_directory(request)?)
                    .await?
                    .git_common_directory
            }
        };
        // A missing repository has no recovery targets. Do not fall back
        // to a caller-supplied directory or mask other listing errors.
        if unavailable && matches!(tokio::fs::try_exists(&common).await, Ok(false)) {
            return Ok(vec![]);
        }
        self.list(&common).await
    }

    async fn run_mutation(
        &self,
        user: &str,
        request: &WorktreeRequest,
        binding: Option<SessionWorktreeBinding>,
        suggested: Option<&str>,
        updates: &mpsc::Sender<TalosResult<WorktreeUpdate>>,
    ) -> TalosResult<WorktreeResult> {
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
            (None, _) => required_directory(request)?.to_owned(),
        };
        if request.operation_id.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "A worktree operation identity is required.",
            ));
        }
        let existing = self.store.worktree_operation(user, request).await?;
        let record = match existing {
            Some(record) => {
                if let Some(result) =
                    Self::replay_operation(&record, &directory, binding.as_ref(), updates).await?
                {
                    return Ok(result);
                }
                record
            }
            None => {
                let record = self
                    .prepare_operation(request, &directory, binding.as_ref(), suggested)
                    .await?;
                self.store
                    .begin_worktree_operation(user, request, &record)
                    .await?;
                send(updates, WorktreeUpdate::Notice(record.notice.clone())).await?;
                record
            }
        };
        let mut notice = record.notice.clone();
        let action = notice.action;
        let directory = &record.source.checkout_root;
        let applied = self.apply(user, request, &record).await;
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
            .finish_worktree_operation(user, request, &notice, applied.as_ref().ok())
            .await?;
        send(updates, WorktreeUpdate::Notice(notice)).await?;
        applied
    }

    async fn replay_operation(
        record: &WorktreeOperationRecord,
        directory: &Path,
        binding: Option<&SessionWorktreeBinding>,
        updates: &mpsc::Sender<TalosResult<WorktreeUpdate>>,
    ) -> TalosResult<Option<WorktreeResult>> {
        let removed_source = record
            .removal
            .as_ref()
            .is_some_and(|removal| removal.binding.checkout_root == directory)
            && !tokio::fs::try_exists(directory).await.map_err(|error| {
                TalosError::internal_with_source("Inspect worktree source.", error)
            })?;
        if binding
            .is_some_and(|saved| saved.git_common_directory != record.source.git_common_directory)
            || (!removed_source
                && git_identity(directory).await?.git_common_directory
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
            return Ok(Some(result.clone()));
        }
        if let GitPlacementStatus::Failed { error } = &record.notice.status {
            return Err(error.clone().into());
        }
        Ok(None)
    }

    async fn prepare_operation(
        &self,
        request: &WorktreeRequest,
        directory: &Path,
        binding: Option<&SessionWorktreeBinding>,
        suggested: Option<&str>,
    ) -> TalosResult<WorktreeOperationRecord> {
        let source = git_identity(directory).await?;
        if binding.is_some_and(|saved| saved.git_common_directory != source.git_common_directory) {
            return Err(TalosError::authorization_denied());
        }
        let (action, removal) = match &request.command {
            WorktreeCommand::Place { placement } => {
                let action = match placement {
                    GitPlacement::CheckoutBranch { .. } => GitPlacementAction::Checkout,
                    GitPlacement::CreateBranch { .. } => GitPlacementAction::Branch,
                    GitPlacement::CreateWorktree { .. } => GitPlacementAction::Worktree,
                    GitPlacement::BindWorktree { .. } => GitPlacementAction::Bind,
                };
                (action, None)
            }
            WorktreeCommand::Remove { checkout, .. } => {
                let binding = linked_checkout(checkout).await?;
                if binding.git_common_directory != source.git_common_directory {
                    return Err(TalosError::authorization_denied());
                }
                let branch = git(&binding.checkout_root, &["branch", "--show-current"])
                    .await?
                    .trim()
                    .into();
                (
                    GitPlacementAction::Remove,
                    Some(WorktreeRemoval { binding, branch }),
                )
            }
            _ => return Err(TalosError::internal("Expected a placement or removal.")),
        };
        let git_operation_id = match &request.command {
            WorktreeCommand::Place {
                placement: GitPlacement::CreateWorktree { branch_name, .. },
            } => {
                super::target::allocate(
                    &self.home,
                    &source.checkout_root,
                    branch_name.as_deref().or(suggested),
                    &self.store,
                )
                .await?
            }
            _ => uuid::Uuid::new_v4().to_string(),
        };
        Ok(WorktreeOperationRecord {
            source,
            removal,
            git_operation_id,
            notice: GitPlacementNotice {
                operation_id: request.operation_id.clone(),
                action,
                status: GitPlacementStatus::Started,
            },
            result: None,
        })
    }

    async fn apply(
        &self,
        user: &str,
        request: &WorktreeRequest,
        record: &WorktreeOperationRecord,
    ) -> TalosResult<WorktreeResult> {
        let session_id = request.session_id.as_str();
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
                        super::target::checkout(&self.home, directory, &record.git_operation_id)
                            .await?
                    }
                    GitPlacement::CheckoutBranch { .. } | GitPlacement::CreateBranch { .. } => {
                        source.checkout_root.clone()
                    }
                };
                self.ensure_available(&target, Some(session_id)).await?;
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
                    self.store.worktree_binding(user, session_id).await?
                }
            }
            WorktreeCommand::Remove { delete_branch, .. } => {
                let target = record
                    .removal
                    .as_ref()
                    .ok_or_else(|| TalosError::internal("The removal target is missing."))?;
                self.ensure_available(&target.binding.checkout_root, None)
                    .await?;
                removal::remove(&source.git_common_directory, target, *delete_branch).await?;
                self.store.worktree_binding(user, session_id).await?
            }
            _ => return Err(TalosError::internal("Expected a placement or removal.")),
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

    async fn ensure_not_owned(&self, checkout: &Path, session_id: Option<&str>) -> TalosResult<()> {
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

    async fn ensure_available(&self, checkout: &Path, session_id: Option<&str>) -> TalosResult<()> {
        self.ensure_not_owned(checkout, session_id).await?;
        // Nested projects do not have a binding. Protect their active Turns under
        // the same worktree lock as admission, placement and removal.
        if tokio::fs::metadata(checkout.join(".git"))
            .await
            .is_ok_and(|entry| entry.is_file())
        {
            for active in self.store.active_worktree_contexts().await? {
                let owner = checkout_owner(&active.tree_identity, &active.session.session_id);
                if Some(owner) != session_id
                    && active
                        .working_directory
                        .as_deref()
                        .is_some_and(|path| path.starts_with(checkout))
                {
                    return Err(TalosError::new(
                        ErrorCode::Conflict,
                        "Another Session is using this worktree.",
                    ));
                }
            }
        }
        Ok(())
    }

    async fn list(&self, directory: &Path) -> TalosResult<Vec<WorktreeEntry>> {
        let output = git(directory, &["worktree", "list", "--porcelain", "-z"]).await?;
        self.list_entries(directory, &output).await
    }

    async fn list_entries(
        &self,
        directory: &Path,
        output: &str,
    ) -> TalosResult<Vec<WorktreeEntry>> {
        let mut entries = Vec::new();
        for record in output.split("\0\0").filter(|record| !record.is_empty()) {
            let fields: Vec<_> = record.split('\0').collect();
            let checkout = fields
                .iter()
                .find_map(|field| field.strip_prefix("worktree "))
                .ok_or_else(|| TalosError::internal("Git did not return a worktree path."))?;
            // Git also reports the main checkout and prunable registrations.
            let Ok(checkout) = tokio::fs::canonicalize(checkout).await else {
                continue;
            };
            let Ok(candidate) = linked_checkout(&checkout).await else {
                continue;
            };
            if candidate.git_common_directory != directory || candidate.checkout_root != checkout {
                continue;
            }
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

impl WorktreeService {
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
    ) -> TalosResult<Option<talos_tools::CheckoutSnapshot>> {
        // Unregistered sessions resolve to Primary. Children inherit the saved
        // root path even when the checkout is no longer accessible.
        let identity = self.store.tree_identity(session_id).await?;
        let owner = checkout_owner(&identity, session_id);
        let Some(binding) = self.store.worktree_binding(user_id, owner).await? else {
            return Ok(None);
        };
        Ok(Some(talos_tools::CheckoutSnapshot {
            verified: Self::validate(Some(&binding)).await.is_ok(),
            path: binding.checkout_root,
        }))
    }
}

fn checkout_owner<'a>(identity: &'a SessionTreeIdentity, session_id: &'a str) -> &'a str {
    match identity {
        SessionTreeIdentity::Primary => session_id,
        SessionTreeIdentity::Subagent {
            tree_root_session_id,
            ..
        } => tree_root_session_id,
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
#[path = "service_tests.rs"]
mod tests;
