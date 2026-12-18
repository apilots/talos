//! Resolve an authenticated file owner before forwarding any operation.
use super::{unavailable, FileGateway};
use talos_auth::Actor;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{FileListRequest, FileScope};

const LOCAL: &str = "embedded";

impl FileGateway {
    async fn authorized(&self, actor: &Actor, node: String) -> TalosResult<String> {
        if node == LOCAL && self.local.is_none() {
            return Err(unavailable());
        }
        self.access.ensure_worker_access(actor, &node).await?;
        Ok(node)
    }

    pub(super) async fn record(&self, actor: &Actor, id: &str, node: &str) -> TalosResult<()> {
        if node != LOCAL {
            self.routes
                .as_ref()
                .ok_or_else(unavailable)?
                .record(&actor.user_id, id, node)
                .await?;
        }
        Ok(())
    }

    pub(super) async fn owner(&self, actor: &Actor, id: &str) -> TalosResult<String> {
        self.owner_except(actor, id, None).await
    }

    pub(super) async fn owner_except(
        &self,
        actor: &Actor,
        id: &str,
        excluded: Option<&str>,
    ) -> TalosResult<String> {
        let recorded = match &self.routes {
            Some(routes) => routes.owner(&actor.user_id, id).await?,
            None => None,
        };
        let node = recorded
            .as_deref()
            .or(actor.selected_computer.as_deref())
            .unwrap_or(LOCAL);
        if excluded == Some(node) {
            return Err(TalosError::new(
                ErrorCode::ResourceNotFound,
                "File unavailable.",
            ));
        }
        self.authorized(actor, node.to_owned()).await
    }

    pub(super) async fn destination(
        &self,
        actor: &Actor,
        scope: &FileScope,
    ) -> TalosResult<String> {
        if let FileScope::Project { project_id } = scope {
            let project = self.access.get_project(actor, project_id).await?;
            return self.authorized(actor, project.execution_node_id).await;
        }
        self.authorized(
            actor,
            actor
                .selected_computer
                .clone()
                .unwrap_or_else(|| LOCAL.to_owned()),
        )
        .await
    }

    pub(super) async fn list_targets(
        &self,
        actor: &Actor,
        request: &FileListRequest,
    ) -> TalosResult<Vec<(String, Vec<String>)>> {
        let project = match request.scope.as_ref() {
            Some(scope @ FileScope::Project { .. }) => Some(self.destination(actor, scope).await?),
            _ => None,
        };
        if let Some(id) = &request.session_id {
            let session = self.access.load_history_session(actor, id).await?;
            if project.is_some_and(|node| node != session.execution_node_id) {
                return Ok(Vec::new());
            }
            let primary = self.authorized(actor, session.execution_node_id).await?;
            let mut targets = vec![(primary.clone(), Vec::new())];
            if let Some(routes) = &self.routes {
                let mut groups = std::collections::BTreeMap::<String, Vec<String>>::new();
                for (node, file_id) in routes.session_references(&actor.user_id, id).await? {
                    if node != primary {
                        groups.entry(node).or_default().push(file_id);
                    }
                }
                for (node, files) in groups {
                    let node = self.authorized(actor, node).await?;
                    for batch in files.chunks(agent_protocol::managed_files::MAX_FILE_REFERENCES) {
                        targets.push((node.clone(), batch.to_vec()));
                    }
                }
            }
            return Ok(targets);
        }
        let nodes = match project {
            // Legacy project uploads can remain in the embedded Manager.
            Some(node)
                if node != LOCAL
                    && self.local.is_some()
                    && self.access.ensure_worker_access(actor, LOCAL).await.is_ok() =>
            {
                vec![LOCAL.to_owned(), node]
            }
            Some(node) => vec![node],
            None => vec![self.destination(actor, &FileScope::Personal).await?],
        };
        Ok(nodes.into_iter().map(|node| (node, Vec::new())).collect())
    }
}
