//! Session maintenance policy shared by local and remote product entry points.
use super::*;

impl TalosService {
    /// Refresh from the owning Computer without staging or rebuilding Server event bodies.
    pub async fn rebuild_session_view(
        &self,
        actor: &Actor,
        session_id: &str,
    ) -> ServiceResult<SessionInfo> {
        let (_activity, session) = self.access.load_session(actor, session_id).await?;
        let _ownership = self.turns.pin_session(session_id)?;
        drop(_activity);
        let _execution_guard = self
            .execution_gate
            .for_node(&session.execution_node_id)
            .write_owned()
            .await;
        self.sessions.ensure_execution_supported(session_id).await?;
        self.turns.refresh_worker_state(&session).await?;
        self.turns.settle_pending_if_idle(session_id).await?;
        let refreshed = self.sessions.resolve_settings(session).await?;
        self.session_for_client(actor, self.sessions.session_info(&refreshed).await?)
            .await
    }

    /// Exclude local admissions before wake, then verify idleness on the owning Worker.
    /// Retain admission through settlement without waking a sleeping Worker.
    /// Resolve the saved Workspace and namespace through that Worker before the
    /// operation; product-host filesystem configuration never supplies execution paths.
    pub async fn run_idle_worker_maintenance<T, F, Fut>(
        &self,
        session_id: &str,
        operation: F,
    ) -> ServiceResult<Option<T>>
    where
        F: FnOnce(agent_protocol::AgentSessionContext) -> Fut,
        Fut: std::future::Future<Output = ServiceResult<T>>,
    {
        self.turns
            .run_when_session_idle(session_id, || async {
                self.sessions.ensure_execution_supported(session_id).await?;
                let session = self
                    .sessions
                    .load_binding(session_id)
                    .await?
                    .ok_or_else(|| {
                        TalosError::new(
                            talos_error::ErrorCode::SessionNotFound,
                            "Dream Memory Session does not exist.",
                        )
                    })?;
                let _activity = match self
                    .nodes
                    .acquire_running_managed_dispatch(&session.user_id, &session.execution_node_id)
                    .await
                {
                    Ok(activity) => activity,
                    Err(error) if error.is_code(talos_error::ErrorCode::ServiceUnavailable) => {
                        return Ok(None)
                    }
                    Err(error) => return Err(error),
                };
                self.sessions.ensure_execution_supported(session_id).await?;
                // Independently registered Workers have no managed process lease.
                // Check the binding before fetching details from a different authority.
                if let Err(error) = self
                    .sessions
                    .ensure_execution_product_binding(&session)
                    .await
                {
                    if error.is_code(talos_error::ErrorCode::PermissionDenied) {
                        return Ok(None);
                    }
                    return Err(error);
                }
                let current = self
                    .sessions
                    .load_record(session_id)
                    .await?
                    .ok_or_else(|| {
                        TalosError::new(
                            talos_error::ErrorCode::SessionNotFound,
                            "Dream Memory Session no longer exists.",
                        )
                    })?;
                if current.execution_node_id != session.execution_node_id
                    || current.agent_id != session.agent_id
                    || current.user_id != session.user_id
                    || current.workspace_id != session.workspace_id
                {
                    return Err(TalosError::new(
                        talos_error::ErrorCode::Conflict,
                        "Dream Memory Session binding changed while waiting for its Worker.",
                    ));
                }
                let context = match self.sessions.ensure_worker_idle(&current).await {
                    Ok((context, _)) => context,
                    Err(error) if error.is_code(talos_error::ErrorCode::ActiveTurnRunning) => {
                        return Ok(None)
                    }
                    Err(error) => return Err(error),
                };
                let result = operation(context).await;
                result.map(Some)
            })
            .await
            .map(Option::flatten)
    }
}
