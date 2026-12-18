//! Authentication and original persisted binding checks shared by both carriers.
use super::*;
#[cfg(feature = "server")]
use agent_protocol::NodeAuth;

impl NodeSessionDataRpc {
    pub(crate) async fn authorize_local_session(
        &self,
        context: &agent_protocol::AgentSessionContext,
    ) -> TalosResult<SessionRecord> {
        self.authorize_scope(
            "embedded",
            &context.session_id,
            &context.agent_id,
            &context.workspace.workspace_id,
            &context.workspace.user_id,
        )
        .await
    }

    #[cfg(feature = "server")]
    pub(super) async fn authorize_attachments(
        &self,
        auth: &NodeAuth,
        caller: pb::CoordinatorCallContext,
        project_id: Option<&str>,
    ) -> TalosResult<SessionRecord> {
        let scope = caller.session.ok_or_else(denied)?;
        let nodes = self.nodes.as_ref().ok_or_else(denied)?;
        nodes.authenticate_lease(auth).await?;
        let record = self
            .authorize_scope(
                &auth.node_id,
                &scope.session_id,
                &scope.agent_id,
                &scope.workspace_id,
                &scope.user_id,
            )
            .await?;
        nodes
            .authorize_session_lease(
                auth,
                &talos_control_plane::SessionLeaseBinding {
                    execution_node_id: &record.execution_node_id,
                    user_id: &record.user_id,
                },
            )
            .await?;
        // A project invocation may narrow an image read to personal files.
        if caller.project_id != record.project_id
            || project_id.is_some_and(|id| Some(id) != record.project_id.as_deref())
        {
            return Err(denied());
        }
        Ok(record)
    }

    async fn session(&self, session_id: &str) -> TalosResult<SessionRecord> {
        self.sessions
            .get_session_record(session_id)
            .await?
            .ok_or_else(|| TalosError::new(ErrorCode::SessionNotFound, "Session was not found"))
    }
    async fn authorize_scope(
        &self,
        computer_id: &str,
        session_id: &str,
        agent_id: &str,
        workspace_id: &str,
        user_id: &str,
    ) -> TalosResult<SessionRecord> {
        let session = self.session(session_id).await?;
        let namespace = self
            .sessions
            .get_workspace_user_id(session_id)
            .await?
            .unwrap_or_else(|| session.user_id.clone());
        if agent_id != session.agent_id
            || user_id != namespace
            || workspace_id != session.workspace_id
            || computer_id != session.execution_node_id
        {
            return Err(denied());
        }
        Ok(session)
    }
}
fn denied() -> TalosError {
    TalosError::new(
        ErrorCode::PermissionDenied,
        "Resource request does not belong to the authorized Session",
    )
}
