//! Verify checkout identity before execution and preview explicit changes before mutation.
use super::*;
use crate::workspace::worktree::path_error;

impl WorktreeService {
    /// Called under the admission guard, before the invocation can start tools.
    pub async fn prepare_admission(
        &self,
        context: &agent_protocol::AgentContext,
        provider: AgentProviderKind,
    ) -> TalosResult<()> {
        let owner = checkout_owner(&context.tree_identity, &context.session.session_id);
        let user = &context.session.workspace.user_id;
        if provider != AgentProviderKind::Kernel
            && self
                .native_binding(owner)
                .await?
                .is_some_and(|(_, b, _)| b.moving_to.is_some())
        {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Recover the interrupted worktree switch before sending another message.",
            ));
        }
        if let Some(binding) = self.store.worktree_binding(user, owner).await? {
            // Kernel can chat and repair without a checkout. External agents
            // start directly in the supplied working directory.
            if provider != AgentProviderKind::Kernel {
                Self::validate(Some(&binding)).await?;
            }
            // Keep the admitted cwd immutable. Re-resolving a newer binding here would
            // silently redirect a prepared Turn, including its already projected input.
            if context.working_directory.as_ref() != Some(&binding.checkout_root)
                && (provider != AgentProviderKind::Kernel
                    || matches!(context.tree_identity, SessionTreeIdentity::Primary))
            {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "The Session worktree changed. Retry with the current checkout.",
                ));
            }
            return Ok(());
        }
        if matches!(context.tree_identity, SessionTreeIdentity::Primary) {
            if let Some(directory) = &context.working_directory {
                let checkout = crate::workspace::worktree::inspect(directory)
                    .await?
                    .checkout;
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
                            .map_err(path_error)?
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

    pub(in crate::workspace::worktree) async fn authorize(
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
                        if let Some(relocation) = &self.relocation {
                            relocation.check(&scope, target.as_deref()).await?;
                        } else {
                            check(scope.clone(), target).await?;
                        }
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

    /// Preview and execution must agree on the source, even after external deletion.
    pub(super) async fn creation_source<'a>(
        request: &'a WorktreeRequest,
        binding: Option<&'a SessionWorktreeBinding>,
    ) -> TalosResult<&'a Path> {
        let Some(saved) = binding else {
            return required_directory(request);
        };
        if Self::validate(Some(saved)).await.is_ok() {
            return Ok(&saved.checkout_root);
        }
        let original = required_directory(request)?;
        if git_identity(original).await?.git_common_directory != saved.git_common_directory {
            return Err(TalosError::authorization_denied());
        }
        Ok(original)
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
                        crate::workspace::worktree::target::canonicalize_existing_ancestor(dir)
                            .await?,
                    ))
                } else if !scope.workspace.root.as_os_str().is_empty() {
                    Ok(Some(
                        crate::workspace::worktree::target::canonicalize_existing_ancestor(
                            &scope.workspace.root,
                        )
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
                let repo = Self::creation_source(request, binding).await?;
                let candidate = crate::workspace::worktree::target::preview_checkout(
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
}
