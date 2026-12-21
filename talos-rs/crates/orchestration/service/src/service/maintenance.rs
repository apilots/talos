//! Session maintenance policy shared by local and remote product entry points.
use super::*;

impl TalosService {
    /// Run bounded retention on an already running Computer without waking it.
    pub(crate) async fn retain_worker_profile(
        &self,
        target: &talos_store::node::NodeRecord,
        request: agent_protocol::WorkerProfileRetentionRequest,
    ) -> ServiceResult<Option<u64>> {
        let node = target.node_id.as_str();
        let actor = target
            .owner_user_id
            .as_deref()
            .map(Actor::regular)
            .unwrap_or_else(Actor::auth_disabled);
        if node == "embedded" {
            if target.mode != talos_types::NodeMode::Embedded
                || target.status != talos_types::NodeStatus::Enabled
            {
                return Ok(None);
            }
        } else {
            if self.node_type != talos_types::NodeType::Managed
                || target.node_type != Some(talos_types::NodeType::Managed)
                || !self.nodes.available_node_ids().await.contains(node)
            {
                // Personal Computers run retention through their local Worker.
                return Ok(None);
            }
            self.nodes
                .ensure_execution_node_type(node, &actor.user_id, talos_types::NodeType::Managed)
                .await?;
        }
        let _dispatch = match self
            .nodes
            .acquire_running_managed_dispatch(&actor.user_id, node)
            .await
        {
            Ok(dispatch) => dispatch,
            // A managed owner may be signed out or no longer entitled. Skip it
            // without granting access or failing maintenance on other Computers.
            Err(error)
                if matches!(
                    error.error_code(),
                    talos_error::ErrorCode::ServiceUnavailable
                        | talos_error::ErrorCode::PermissionDenied
                ) =>
            {
                return Ok(None)
            }
            Err(error) => return Err(error),
        };
        // Background maintenance already passed the owner/entitlement and running
        // lifecycle fence above. Do not re-authorize it as a synthetic free user.
        let environment = self
            .access
            .coordinator()
            .worker_environment(node, &actor.user_id)
            .await?;
        let result = environment
            .retain_profile(crate::access::worker_environment_context(&actor), request)
            .await?;
        Ok(Some(result.deleted))
    }

    /// Refresh from the owning Computer without staging or rebuilding Server event bodies.
    pub async fn rebuild_session_view(
        &self,
        actor: &Actor,
        session_id: &str,
    ) -> ServiceResult<SessionInfo> {
        let session = self.access.load_session_binding(actor, session_id).await?;
        let _activity = self.acquire_session_worker(actor, &session).await?;
        let _ownership = self.turns.pin_session(session_id)?;
        drop(_activity);
        let _execution_guard = self
            .execution_gate
            .for_node(&session.execution_node_id)
            .write_owned()
            .await;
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
                // Check the binding again after acquiring the dispatch lease.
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
                    .load_binding(session_id)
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
