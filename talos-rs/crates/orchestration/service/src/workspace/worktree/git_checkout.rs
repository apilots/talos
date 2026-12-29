use crate::{Actor, ServiceResult, TalosService};
use talos_types::{GitCheckoutRequest, GitCheckoutResponse, GitCheckoutSource, SessionKind};

impl TalosService {
    /// The private Server principal can target local executable Standard Sessions.
    /// Use only the persisted owner for the existing Session and project checks.
    pub async fn manage_system_worktree(
        &self,
        host_id: &str,
        request: talos_types::GitWorktreeRequest,
    ) -> ServiceResult<talos_types::GitWorktreeResponse> {
        use talos_error::TalosError;
        use talos_types::{GitWorktreeRequest as Request, RuntimePolicy};

        if self.runtime_policy != RuntimePolicy::SharedServer || host_id.trim().is_empty() {
            return Err(TalosError::authorization_denied());
        }
        // The system principal can propose a removal, never respond as the owner.
        let session_id = match &request {
            Request::RecoverWithFreshContext { .. } | Request::RespondRemoval { .. } => {
                return Err(TalosError::authorization_denied())
            }
            Request::Defer { session_id, .. }
            | Request::Create { session_id, .. }
            | Request::Remove { session_id, .. }
            | Request::SwitchStatus { session_id, .. }
            | Request::Status { session_id }
            | Request::List { session_id }
            | Request::Rebind { session_id, .. }
            | Request::Unbind { session_id } => session_id,
        };
        let session = self
            .sessions
            .load_binding(session_id)
            .await?
            .ok_or_else(TalosError::authorization_denied)?;
        if session.session_kind != SessionKind::Standard || session.tree_root_session_id.is_some() {
            return Err(TalosError::authorization_denied());
        }
        self.sessions.ensure_execution_supported(session_id).await?;
        let owner = Actor::regular(&session.user_id);
        if let Some(project_id) = &session.project_id {
            self.access
                .ensure_project_access(&owner, project_id)
                .await?;
        }
        self.manage_git_worktree(&owner, request).await
    }

    /// Manage the authenticated Session on its execution host, never a client-supplied node.
    pub async fn manage_git_worktree(
        &self,
        actor: &Actor,
        request: talos_types::GitWorktreeRequest,
    ) -> ServiceResult<talos_types::GitWorktreeResponse> {
        use talos_error::{ErrorCode, TalosError};
        use talos_types::{
            GitPlacement, GitWorktreeRequest as Request, GitWorktreeResponse, WorktreeCommand,
        };
        let session_id = match &request {
            Request::Defer { session_id, .. }
            | Request::Create { session_id, .. }
            | Request::Remove { session_id, .. }
            | Request::RecoverWithFreshContext { session_id, .. }
            | Request::RespondRemoval { session_id, .. }
            | Request::SwitchStatus { session_id, .. }
            | Request::Status { session_id }
            | Request::List { session_id }
            | Request::Rebind { session_id, .. }
            | Request::Unbind { session_id } => session_id.clone(),
        };
        let session = self.access.load_session(actor, &session_id).await?;
        if session.session_kind != SessionKind::Standard {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Worktree management requires a standard Session.",
            ));
        }
        let mut operation = None;
        let mut reset = None;
        let command = match request {
            Request::Defer {
                client_request_id,
                continue_task,
                change,
                ..
            } => {
                return self
                    .defer_worktree(&session, client_request_id, continue_task, change)
                    .await
            }
            Request::SwitchStatus { operation_id, .. } => {
                operation = Some(operation_id);
                WorktreeCommand::Read
            }
            Request::Status { .. } => WorktreeCommand::Read,
            Request::List { .. } => WorktreeCommand::List,
            Request::Create {
                branch_name,
                base_ref,
                ..
            } => {
                if self
                    .sessions
                    .resolve_unbound_directory(&session)
                    .await?
                    .is_none()
                    && self
                        .sessions
                        .execution_worktree_snapshot(&session)
                        .await?
                        .is_none()
                {
                    return Err(TalosError::new(
                        ErrorCode::InvalidRequest,
                        "Select a Git working directory.",
                    ));
                }
                WorktreeCommand::Place {
                    placement: GitPlacement::CreateWorktree {
                        branch_name,
                        base_ref,
                    },
                }
            }
            Request::Rebind { checkout, .. } => WorktreeCommand::Place {
                placement: GitPlacement::BindWorktree { checkout },
            },
            Request::Unbind { .. } => WorktreeCommand::Unbind,
            Request::Remove {
                checkout,
                merged_into,
                ..
            } => {
                return self
                    .request_worktree_removal(actor, &session, checkout, merged_into)
                    .await
            }
            Request::RecoverWithFreshContext {
                checkout, expected, ..
            } => {
                if actor.auth_disabled || actor.user_id != session.user_id {
                    return Err(TalosError::authorization_denied());
                }
                reset = Some(expected);
                match checkout {
                    Some(checkout) if checkout.is_absolute() => WorktreeCommand::Place {
                        placement: GitPlacement::BindWorktree { checkout },
                    },
                    None => WorktreeCommand::Unbind,
                    _ => {
                        return Err(TalosError::new(
                            ErrorCode::InvalidPath,
                            "Select an absolute checkout path.",
                        ))
                    }
                }
            }
            Request::RespondRemoval {
                operation_id,
                response,
                ..
            } => {
                return self
                    .respond_worktree_removal(actor, &session, operation_id, response)
                    .await
            }
        };
        if matches!(command, WorktreeCommand::Read | WorktreeCommand::List) {
            let result = self.sessions.worktree_result(&session, command).await?;
            let removal = self.latest_removal(&session).await?;
            let native_recovery = self.native_recovery(&session, result.unavailable).await?;
            return Ok(GitWorktreeResponse {
                deferred: self.latest_switch(&session, operation.as_deref()).await?,
                checkout: result.binding.map(|binding| binding.checkout_root),
                unavailable: result.unavailable || native_recovery.is_some(),
                native_recovery,
                worktrees: result.worktrees,
                removal,
            });
        }
        self.sessions
            .ensure_execution_supported(&session_id)
            .await?;
        let _ownership = self.turns.pin_session(&session_id)?;
        self.turns
            .run_session_maintenance(&session_id, || async {
                let _execution_guard = self
                    .execution_gate
                    .for_key(talos_types::LOCAL_COMPUTER_ID)
                    .write_owned()
                    .await;
                let session = self.access.load_session(actor, &session_id).await?;
                if session.session_kind != SessionKind::Standard {
                    return Err(TalosError::new(
                        ErrorCode::InvalidRequest,
                        "Worktree management requires a standard Session.",
                    ));
                }
                let (scope, cursor) = self.turns.ensure_session_idle(&session.binding()).await?;
                self.sessions.reject_pending_switch(&session.id).await?;
                let result = self
                    .idle_placement(
                        &session,
                        scope,
                        cursor,
                        command,
                        reset,
                        uuid::Uuid::new_v4().to_string(),
                    )
                    .await?;
                Ok(GitWorktreeResponse {
                    deferred: None,
                    checkout: result.binding.map(|binding| binding.checkout_root),
                    unavailable: result.unavailable,
                    worktrees: result.worktrees,
                    native_recovery: None,
                    removal: None,
                })
            })
            .await
    }

    /// Inspect refs on the persisted owner of the Project or Session.
    pub async fn read_git_checkout(
        &self,
        actor: &Actor,
        request: GitCheckoutRequest,
    ) -> ServiceResult<GitCheckoutResponse> {
        let directory = match request.source {
            GitCheckoutSource::Project { project_id } => {
                self.project_record(actor, &project_id).await?.directory
            }
            GitCheckoutSource::Session { session_id } => {
                let session = self.access.load_session(actor, &session_id).await?;
                if session.session_kind != SessionKind::Standard {
                    return Ok(GitCheckoutResponse { checkout: None });
                }
                let Some(directory) = self.sessions.resolve_working_directory(&session).await?
                else {
                    return Ok(GitCheckoutResponse { checkout: None });
                };
                directory
            }
        };
        self.local_environment(actor, Some(talos_types::LOCAL_COMPUTER_ID))
            .await?
            .git_checkout(crate::access::environment_context(actor), directory)
            .await
    }

    /// List all linked worktrees recorded on the selected Computer, grouped by repository.
    pub async fn list_git_worktree_inventory(
        &self,
        actor: &Actor,
        request: talos_types::WorktreeInventoryListRequest,
    ) -> ServiceResult<talos_types::WorktreeInventoryListResponse> {
        let node = request
            .node_id
            .unwrap_or_else(|| talos_types::LOCAL_COMPUTER_ID.to_owned());
        let node = self.resolve_computer_node(actor, &node).await?;
        crate::workspace::environment_actor(&crate::access::environment_context(actor))?;
        self.local_environment(actor, Some(&node)).await?;
        let worktrees = self.sessions.worktrees.as_ref().ok_or_else(|| {
            talos_error::TalosError::new(
                talos_error::ErrorCode::ServiceUnavailable,
                "Worktree management is unavailable on this Computer.",
            )
        })?;
        let bindings = worktrees.store.list_worktree_bindings().await?;
        let session_ids: Vec<String> = bindings.into_iter().map(|row| row.session_id).collect();
        let titles = self.sessions.session_titles(&session_ids).await?;
        worktrees.list_inventory(&titles).await
    }

    /// Safely remove an idle, clean linked worktree on the selected Computer, preserving its branch.
    pub async fn remove_git_worktree_inventory(
        &self,
        actor: &Actor,
        request: talos_types::WorktreeInventoryRemoveRequest,
    ) -> ServiceResult<talos_types::WorktreeInventoryRemoveResponse> {
        let node = request
            .node_id
            .unwrap_or_else(|| talos_types::LOCAL_COMPUTER_ID.to_owned());
        let node = self.resolve_computer_node(actor, &node).await?;
        crate::workspace::environment_actor(&crate::access::environment_context(actor))?;
        self.local_environment(actor, Some(&node)).await?;
        let worktrees = self.sessions.worktrees.as_ref().ok_or_else(|| {
            talos_error::TalosError::new(
                talos_error::ErrorCode::ServiceUnavailable,
                "Worktree management is unavailable on this Computer.",
            )
        })?;
        let canonical = super::target::canonicalize_existing_ancestor(&request.checkout)
            .await
            .unwrap_or_else(|_| request.checkout.clone());
        let session_ids: Vec<String> = worktrees
            .store
            .list_worktree_bindings()
            .await?
            .into_iter()
            .filter(|row| {
                row.binding.checkout_root == canonical
                    || row.binding.checkout_root == request.checkout
            })
            .map(|row| row.session_id)
            .collect();
        let unbound_directories = self
            .sessions
            .session_unbound_directories(&session_ids)
            .await?;
        worktrees
            .remove_inventory_checkout(
                &request.checkout,
                request.merged_into.as_deref(),
                &unbound_directories,
            )
            .await
    }
}
