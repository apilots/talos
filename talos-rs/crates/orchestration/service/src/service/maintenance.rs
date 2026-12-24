//! Session maintenance policy shared by local and remote product entry points.
use super::*;

impl TalosService {
    /// Run bounded retention on an already running Computer without waking it.
    pub(crate) async fn retain_local_profile(
        &self,
        target: &talos_store::node::NodeRecord,
        request: agent_protocol::ProfileRetentionRequest,
    ) -> ServiceResult<Option<u64>> {
        let node = target.node_id.as_str();
        if node != talos_types::LOCAL_COMPUTER_ID
            || target.mode() != talos_types::NodeMode::Local
            || target.status != talos_types::NodeStatus::Enabled
        {
            return Ok(None);
        }
        let actor = target
            .owner_user_id
            .as_deref()
            .map(Actor::regular)
            .unwrap_or_else(Actor::auth_disabled);
        let environment = self.access.local_environment(&actor, node).await?;
        let result = environment
            .retain_profile(crate::access::environment_context(&actor), request)
            .await?;
        Ok(Some(result.deleted))
    }

    pub async fn form_dream_memory(
        &self,
        params: agent_protocol::DreamMemoryParams,
    ) -> ServiceResult<agent_protocol::DreamMemoryResult> {
        self.turns.form_dream_memory(params).await
    }

    pub async fn generate_session_title(
        &self,
        params: agent_protocol::AgentSessionTitleParams,
    ) -> ServiceResult<Option<agent_protocol::AgentSessionTitleResult>> {
        self.turns.execution.generate_session_title(params).await
    }

    pub async fn read_session_execution_state(
        &self,
        session: agent_protocol::AgentSessionContext,
    ) -> ServiceResult<Option<agent_protocol::SessionExecutionState>> {
        self.turns
            .execution
            .read_session_execution_state(session)
            .await
    }

    pub async fn local_execution_environment(
        &self,
        actor: &Actor,
        node_id: &str,
    ) -> ServiceResult<Arc<dyn agent_protocol::NodeEnvironment>> {
        self.access.local_environment(actor, node_id).await
    }

    pub async fn ensure_new_session_eligible(
        &self,
        actor: &Actor,
        provider_kind: talos_types::AgentProviderKind,
        bound_agent_id: Option<&str>,
        target_node_id: Option<&str>,
    ) -> ServiceResult<()> {
        self.access
            .ensure_new_session_eligible(actor, provider_kind, bound_agent_id, target_node_id)
            .await
    }

    /// Refresh from the owning Computer without staging or rebuilding Server event bodies.
    pub async fn rebuild_session_view(
        &self,
        actor: &Actor,
        session_id: &str,
    ) -> ServiceResult<SessionInfo> {
        let session = self.access.load_session_binding(actor, session_id).await?;
        self.ensure_session_execution_ready(&session).await?;
        let _ownership = self.turns.pin_session(session_id)?;
        let _execution_guard = self
            .execution_gate
            .for_key(talos_types::LOCAL_COMPUTER_ID)
            .write_owned()
            .await;
        self.turns.refresh_execution_state(&session).await?;
        self.turns.settle_pending_if_idle(session_id).await?;
        let refreshed = self.sessions.resolve_settings(session).await?;
        self.session_for_client(actor, self.sessions.session_info(&refreshed).await?)
            .await
    }

    /// Exclude local admissions before wake, then verify idleness on the execution runtime.
    /// Retain admission through settlement without waking a sleeping runtime.
    /// Resolve the saved Workspace and namespace through the execution environment before the
    /// operation; product-host filesystem configuration never supplies execution paths.
    pub async fn run_idle_execution_maintenance<T, F, Fut>(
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
                if current.provider_kind != session.provider_kind
                    || current.bound_agent_id != session.bound_agent_id
                    || current.user_id != session.user_id
                    || current.workspace_id != session.workspace_id
                {
                    return Err(TalosError::new(
                        talos_error::ErrorCode::Conflict,
                        "Dream Memory Session binding changed while waiting for its execution runtime.",
                    ));
                }
                let context = match self.sessions.ensure_session_idle(&current).await {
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
