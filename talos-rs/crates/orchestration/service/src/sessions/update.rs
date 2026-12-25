use crate::{Actor, ServiceResult, TalosService};
use talos_error::TalosError;
use talos_store::session::SessionRecord;
use talos_types::{SessionInfo, SessionPatch};

impl TalosService {
    pub(crate) async fn refresh_session_settings_binding(
        &self,
        record: &SessionRecord,
    ) -> ServiceResult<crate::turns::SettingsRefreshOutcome> {
        if self.turns.execution.environment.is_none() {
            return Ok(crate::turns::SettingsRefreshOutcome::Unsupported);
        }
        self.nodes
            .validate_environment_node(talos_types::LOCAL_COMPUTER_ID)
            .await?;
        if let Some(automation) = &self.session_automation {
            if self.turns.supports_binding_refresh() {
                automation.refresh_session_binding(record).await?;
                return Ok(crate::turns::SettingsRefreshOutcome::Refreshed);
            }
        }
        self.turns.refresh_settings_binding(record).await
    }

    pub async fn patch_session(
        &self,
        actor: &Actor,
        session_id: &str,
        patch: SessionPatch,
    ) -> ServiceResult<SessionInfo> {
        let session = self.access.load_session(actor, session_id).await?;
        if patch.is_pin_only() {
            let patched = self.access.patch_session(session, patch).await?;
            return self
                .session_for_client(actor, self.sessions.session_info(&patched.record).await?)
                .await;
        }
        let _ownership = self.turns.pin_session(session_id)?;
        let updated = self
            .turns
            .run_session_maintenance(session_id, || async {
                let _execution_guard = self
                    .execution_gate
                    .for_key(talos_types::LOCAL_COMPUTER_ID)
                    .write_owned()
                    .await;
                let session = self.access.load_session(actor, session_id).await?;
                let patched = self.access.patch_session(session, patch).await?;
                if patched.settings_changed {
                    match self
                        .refresh_session_settings_binding(&patched.record)
                        .await?
                    {
                        crate::turns::SettingsRefreshOutcome::Refreshed
                        | crate::turns::SettingsRefreshOutcome::Unsupported => {}
                    }
                }
                Ok(patched.record)
            })
            .await?;
        self.session_for_client(actor, self.sessions.session_info(&updated).await?)
            .await
    }

    pub(crate) async fn ensure_session_execution_ready(
        &self,
        session: &SessionRecord,
    ) -> ServiceResult<()> {
        self.sessions.ensure_execution_supported(&session.id).await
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

    pub async fn clear_session(
        &self,
        actor: &Actor,
        session_id: &str,
    ) -> ServiceResult<SessionInfo> {
        // A previous Clear may have committed on the execution runtime before the mapping advanced.
        let session = self.access.load_session_binding(actor, session_id).await?;
        self.ensure_session_execution_ready(&session).await?;
        let _ownership = self.turns.pin_session(session_id)?;
        let _automation_write = match self.session_automation.as_ref() {
            Some(automation) => Some(automation.write_lock().await),
            None => None,
        };
        let before_clear: Option<crate::turns::MaintenanceBeforeCommit> =
            self.session_automation.clone().map(|automation| {
                let id = session.id.clone();
                Box::pin(async move { automation.settle_if_bound(&id).await })
                    as crate::turns::MaintenanceBeforeCommit
            });
        let cleared = self
            .turns
            .run_session_maintenance(session_id, || async {
                let _execution_guard = self
                    .execution_gate
                    .for_key(talos_types::LOCAL_COMPUTER_ID)
                    .write_owned()
                    .await;
                let cursor = self.turns.prepare_session_destruction(&session).await?;
                self.turns
                    .clear_session_with_hook(session, cursor, before_clear)
                    .await
            })
            .await?;
        if let Some(automation) = &self.session_automation {
            automation.forget_session_dispatch(session_id);
        }
        Ok(cleared)
    }

    pub async fn close_session(&self, actor: &Actor, session_id: &str) -> ServiceResult<()> {
        let session = self.access.load_session(actor, session_id).await?;
        let _ownership = self.turns.pin_session(session_id)?;
        self.turns
            .run_session_maintenance(session_id, || async {
                let _execution_guard = self
                    .execution_gate
                    .for_key(talos_types::LOCAL_COMPUTER_ID)
                    .write_owned()
                    .await;
                self.sessions.ensure_execution_supported(&session.id).await
            })
            .await
    }
}
