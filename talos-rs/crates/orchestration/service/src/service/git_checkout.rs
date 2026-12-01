use super::{ServiceResult, TalosService};
use crate::Actor;
use talos_types::{GitCheckoutRequest, GitCheckoutResponse, GitCheckoutSource, SessionKind};

impl TalosService {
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
                if session.session_kind != SessionKind::Standard || session.project_id.is_none() {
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
