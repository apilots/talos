//! Resolve an authenticated Computer before forwarding any operation.
use super::{unavailable, FileGateway};
use talos_auth::Actor;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::FileScope;

const LOCAL: &str = "embedded";

impl FileGateway {
    pub(super) async fn authorized(&self, actor: &Actor, node: String) -> TalosResult<String> {
        if node == LOCAL && self.local.is_none() {
            return Err(unavailable());
        }
        self.access.ensure_worker_access(actor, &node).await?;
        Ok(node)
    }

    pub(in crate::service) async fn selected(&self, actor: &Actor) -> TalosResult<String> {
        self.authorized(
            actor,
            actor
                .selected_computer
                .clone()
                .unwrap_or_else(|| LOCAL.to_owned()),
        )
        .await
    }

    pub(super) async fn destination(
        &self,
        actor: &Actor,
        scope: Option<&FileScope>,
        session_id: Option<&str>,
    ) -> TalosResult<String> {
        let project = match scope {
            Some(FileScope::Project { project_id }) => Some(
                self.access
                    .get_project(actor, project_id)
                    .await?
                    .execution_node_id,
            ),
            _ => None,
        };
        if let Some(id) = session_id {
            let session = self.access.load_history_session(actor, id).await?;
            if project.is_some_and(|node| node != session.execution_node_id) {
                return Err(TalosError::new(
                    ErrorCode::ResourceNotFound,
                    "Session unavailable.",
                ));
            }
            return self.authorized(actor, session.execution_node_id).await;
        }
        match project {
            Some(node) => self.authorized(actor, node).await,
            None => self.selected(actor).await,
        }
    }
}
