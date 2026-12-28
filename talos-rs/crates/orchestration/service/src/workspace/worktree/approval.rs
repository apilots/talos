//! Removal uses the existing checkout receipt, independently of an Agent Turn.
use crate::{Actor, TalosService};
use std::path::PathBuf;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::session::SessionRecord;
use talos_types::{
    ExternalPermissionResponse, GitWorktreeRemoval, GitWorktreeRemovalState as State,
    GitWorktreeResponse, SessionKind, UserActionResponse, WorktreeCommand, WorktreeRequest,
};

impl TalosService {
    pub(super) async fn latest_removal(
        &self,
        session: &SessionRecord,
    ) -> TalosResult<Option<GitWorktreeRemoval>> {
        let Some(runtime) = &self.sessions.worktrees else {
            return Ok(None);
        };
        let user = self.sessions.workspace_user_id(&session.binding()).await?;
        runtime
            .store
            .latest_worktree_removal(&user, &session.id)
            .await
    }

    async fn removal_response(
        &self,
        session: &SessionRecord,
        removal: Option<GitWorktreeRemoval>,
    ) -> TalosResult<GitWorktreeResponse> {
        let result = self
            .sessions
            .worktree_result(session, WorktreeCommand::Read)
            .await?;
        Ok(GitWorktreeResponse {
            deferred: None,
            checkout: result.binding.map(|b| b.checkout_root),
            unavailable: result.unavailable,
            worktrees: vec![],
            native_recovery: None,
            removal,
        })
    }

    pub(super) async fn request_worktree_removal(
        &self,
        actor: &Actor,
        session: &SessionRecord,
        checkout: PathBuf,
        merged_into: String,
    ) -> TalosResult<GitWorktreeResponse> {
        if actor.auth_disabled || actor.user_id != session.user_id {
            return Err(TalosError::authorization_denied());
        }
        self.sessions
            .ensure_execution_supported(&session.id)
            .await?;
        let runtime = self
            .sessions
            .worktrees
            .as_ref()
            .ok_or_else(TalosError::authorization_denied)?;
        let user = self.sessions.workspace_user_id(&session.binding()).await?;
        let request = WorktreeRequest {
            session_id: session.id.clone(),
            operation_id: uuid::Uuid::new_v4().to_string(),
            directory: self.sessions.resolve_unbound_directory(session).await?,
            caller: None,
            turn_text: vec![],
            command: WorktreeCommand::Remove {
                checkout,
                delete_branch: false,
            },
        };
        let removal = runtime
            .request_removal(&user, &request, merged_into)
            .await?;
        self.removal_response(session, Some(removal)).await
    }

    pub(super) async fn respond_worktree_removal(
        &self,
        actor: &Actor,
        session: &SessionRecord,
        operation_id: String,
        response: UserActionResponse,
    ) -> TalosResult<GitWorktreeResponse> {
        if actor.auth_disabled || actor.user_id != session.user_id {
            return Err(TalosError::authorization_denied());
        }
        self.sessions
            .ensure_execution_supported(&session.id)
            .await?;
        let approve = match response {
            UserActionResponse::ExternalPermission(
                ExternalPermissionResponse::SelectedOption { option_id },
            ) if option_id == "remove" => true,
            UserActionResponse::ExternalPermission(
                ExternalPermissionResponse::SelectedOption { option_id },
            ) if option_id == "keep" => false,
            UserActionResponse::ExternalPermission(ExternalPermissionResponse::Cancelled) => false,
            _ => {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Expected a one-time worktree removal decision.",
                ))
            }
        };
        let runtime = self
            .sessions
            .worktrees
            .as_ref()
            .ok_or_else(TalosError::authorization_denied)?;
        let user = self.sessions.workspace_user_id(&session.binding()).await?;
        runtime
            .store
            .decide_worktree_removal(&user, &session.id, &operation_id, approve)
            .await?;
        if approve {
            self.finish_worktree_removal(&session.id, &user, &operation_id)
                .await?;
        }
        self.removal_response(session, self.latest_removal(session).await?)
            .await
    }

    // Reuse the host's existing reconciliation tick for busy Sessions and restarts.
    pub async fn recover_worktree_removals(&self) -> TalosResult<()> {
        let Some(runtime) = &self.sessions.worktrees else {
            return Ok(());
        };
        for (session_id, user, id) in runtime.store.approved_worktree_removals().await? {
            if let Err(error) = self.finish_worktree_removal(&session_id, &user, &id).await {
                talos_logging::report_error(&error);
            }
        }
        Ok(())
    }

    async fn finish_worktree_removal(
        &self,
        session_id: &str,
        user: &str,
        id: &str,
    ) -> TalosResult<()> {
        let result = self
            .turns
            .run_when_session_idle(session_id, || async {
                let _ownership = match self.turns.pin_session(session_id) {
                    Err(error) if error.is_code(ErrorCode::SessionHeld) => return Ok(()),
                    result => result?,
                };
                let _execution_guard = self
                    .execution_gate
                    .for_key(talos_types::LOCAL_COMPUTER_ID)
                    .write_owned()
                    .await;
                let binding = self
                    .sessions
                    .load_binding(session_id)
                    .await?
                    .ok_or_else(TalosError::authorization_denied)?;
                if binding.session_kind != SessionKind::Standard
                    || self.sessions.workspace_user_id(&binding).await? != user
                {
                    return Err(TalosError::authorization_denied());
                }
                self.sessions.ensure_execution_supported(session_id).await?;
                let session = self
                    .access
                    .load_session(&Actor::regular(&binding.user_id), session_id)
                    .await?;
                let Some(approval) = self
                    .latest_removal(&session)
                    .await?
                    .filter(|a| a.operation_id == id && a.state == State::Approved)
                else {
                    return Ok(());
                };
                self.turns.ensure_session_idle(&binding).await?;
                self.sessions
                    .worktree_result_for_operation(
                        &session,
                        WorktreeCommand::Remove {
                            checkout: approval.checkout,
                            delete_branch: false,
                        },
                        id.to_owned(),
                    )
                    .await?;
                Ok(())
            })
            .await;
        if let Err(error) = result {
            if let Some(runtime) = &self.sessions.worktrees {
                runtime
                    .store
                    .fail_worktree_removal(user, session_id, id, &error)
                    .await?;
            }
            return Err(error);
        }
        Ok(())
    }
}
