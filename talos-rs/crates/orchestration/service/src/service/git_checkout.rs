use super::{ServiceResult, TalosService};
use crate::Actor;
use talos_types::{GitCheckoutRequest, GitCheckoutResponse, GitCheckoutSource, SessionKind};

impl TalosService {
    /// Manage the authenticated Session on its owning Worker, never a client-supplied node.
    pub async fn manage_git_worktree(
        &self,
        actor: &Actor,
        request: talos_types::GitWorktreeRequest,
    ) -> ServiceResult<talos_types::GitWorktreeResponse> {
        use futures_util::StreamExt;
        use talos_error::{ErrorCode, TalosError};
        use talos_types::{
            GitPlacement, GitWorktreeRequest as Request, GitWorktreeResponse, WorktreeCommand,
            WorktreeUpdate,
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
        let mut updates = self
            .sessions
            .worktree_updates(&session, command, uuid::Uuid::new_v4().to_string())
            .await?;
        while let Some(update) = updates.next().await {
            if let WorktreeUpdate::Completed(result) = update? {
                return Ok(GitWorktreeResponse {
                    checkout: result.binding.map(|binding| binding.checkout_root),
                    unavailable: result.unavailable,
                    worktrees: result.worktrees,
                });
            }
        }
        Err(TalosError::new(
            ErrorCode::ServiceUnavailable,
            "Worker worktree management ended without a result.",
        ))
    }

    /// Inspect refs on the persisted owner of the Project or Session.
    pub async fn read_git_checkout(
        &self,
        actor: &Actor,
        request: GitCheckoutRequest,
    ) -> ServiceResult<GitCheckoutResponse> {
        let (node_id, directory) = match request.source {
            GitCheckoutSource::Project { project_id } => {
                let project = self.access.get_project(actor, &project_id).await?;
                (project.execution_node_id, project.directory)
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
                (session.execution_node_id, directory)
            }
        };
        self.worker_environment(actor, Some(&node_id))
            .await?
            .git_checkout(crate::access::worker_environment_context(actor), directory)
            .await
    }
}
