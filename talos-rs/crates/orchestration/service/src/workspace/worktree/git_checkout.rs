use crate::{Actor, ServiceResult, TalosService};
use talos_types::{GitCheckoutRequest, GitCheckoutResponse, GitCheckoutSource, SessionKind};

impl TalosService {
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
        let (session_id, command) = match request {
            Request::Status { session_id } => (session_id, WorktreeCommand::Read),
            Request::List { session_id } => (session_id, WorktreeCommand::List),
            Request::Rebind {
                session_id,
                checkout,
            } => (
                session_id,
                WorktreeCommand::Place {
                    placement: GitPlacement::BindWorktree { checkout },
                },
            ),
            Request::Unbind { session_id } => (session_id, WorktreeCommand::Unbind),
        };
        let session = self.access.load_session(actor, &session_id).await?;
        if session.session_kind != SessionKind::Standard {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Worktree management requires a standard Session.",
            ));
        }
        if matches!(command, WorktreeCommand::Read | WorktreeCommand::List) {
            let result = self.sessions.worktree_result(&session, command).await?;
            return Ok(GitWorktreeResponse {
                checkout: result.binding.map(|binding| binding.checkout_root),
                unavailable: result.unavailable,
                worktrees: result.worktrees,
            });
        }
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
                self.turns.ensure_session_idle(&session.binding()).await?;
                let result = self.sessions.worktree_result(&session, command).await?;
                Ok(GitWorktreeResponse {
                    checkout: result.binding.map(|binding| binding.checkout_root),
                    unavailable: result.unavailable,
                    worktrees: result.worktrees,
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
}
