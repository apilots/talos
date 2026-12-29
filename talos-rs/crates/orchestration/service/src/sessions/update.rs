use crate::{Actor, ServiceResult, TalosService};
use talos_store::session::SessionBinding;
use talos_types::{SessionInfo, SessionPatch};

impl TalosService {
    pub async fn patch_session(
        &self,
        actor: &Actor,
        session_id: &str,
        patch: SessionPatch,
    ) -> ServiceResult<SessionInfo> {
        if patch.is_metadata_only() {
            let session = self.access.load_session(actor, session_id).await?;
            let patched = self.sessions.patch_existing_session(session, patch).await?;
            return self
                .session_for_client(actor, self.sessions.session_info(&patched.record).await?)
                .await;
        }
        let session = self.access.load_session_binding(actor, session_id).await?;
        let ownership = self.turns.pin_session(session_id)?;
        self.turns.recover_aborted_admission(&session).await?;
        let ingress = self
            .turns
            .session_gate()
            .reserve_maintenance_ingress(session_id)?;
        let execution = self
            .execution_gate
            .for_key(talos_types::LOCAL_COMPUTER_ID)
            .write_owned()
            .await;
        let service = self.clone();
        let actor_for_patch = actor.clone();
        // A disconnect must not separate a committed settings change from its queue binding.
        let updated = self
            .turns
            .finish_maintenance(ingress.token(), async move {
                let _guards = (ownership, ingress, execution);
                service
                    .turns
                    .reconcile_session_if_needed(&session.id)
                    .await?;
                let session = service
                    .access
                    .load_session(&actor_for_patch, &session.id)
                    .await?;
                let patched = service
                    .sessions
                    .patch_existing_session(session, patch)
                    .await?;
                if patched.settings_changed {
                    match service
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
        session: &SessionBinding,
    ) -> ServiceResult<()> {
        self.sessions.ensure_execution_supported(&session.id).await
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

    /// Release one idle Session's live resources while keeping it available for later Turns.
    pub async fn close_session(&self, actor: &Actor, session_id: &str) -> ServiceResult<()> {
        let session = self.access.load_session_binding(actor, session_id).await?;
        self.turns.close_session(session).await
    }

    pub async fn clear_session(
        &self,
        actor: &Actor,
        session_id: &str,
    ) -> ServiceResult<SessionInfo> {
        // A previous Clear may have committed on the execution runtime before the mapping advanced.
        let session = self.access.load_session_binding(actor, session_id).await?;
        self.ensure_session_execution_ready(&session).await?;
        let ownership = self.turns.pin_session(session_id)?;
        let before_clear: Option<crate::turns::MaintenanceBeforeCommit> =
            self.session_automation.clone().map(|automation| {
                let id = session.id.clone();
                Box::pin(async move { automation.settle_if_bound(&id).await })
                    as crate::turns::MaintenanceBeforeCommit
            });
        let gate = self.turns.session_gate();
        let token = gate.next_operation_token();
        let ingress = gate.reserve_maintenance_with_token(
            session_id,
            token,
            Some(crate::turns::SessionMaintenance::Clear),
        )?;
        // A disconnected caller releases Computer admission. The owned cleanup
        // retains the Session and automation guards until it settles.
        let _execution = self
            .execution_gate
            .for_key(talos_types::LOCAL_COMPUTER_ID)
            .write_owned()
            .await;
        // Keep the same order as settings updates: Computer, automation, queue.
        let automation_write = match self.session_automation.as_ref() {
            Some(automation) => Some(automation.write_lock().await),
            None => None,
        };
        let cursor = crate::turns::session_gate::with_maintenance_token(
            token,
            self.turns.prepare_session_destruction(&session),
        )
        .await?;
        let turns = self.turns.clone();
        let automation = self.session_automation.clone();
        let coordinated = session.session_kind != talos_types::SessionKind::Standard;
        let cleared = self
            .turns
            .finish_maintenance(token, async move {
                let _guards = (ownership, automation_write, ingress);
                let id = session.id.clone();
                let cleared = turns
                    .clear_session_with_hook(session, cursor, before_clear)
                    .await?;
                if let Some(automation) = automation {
                    automation.forget_session_dispatch(&id);
                }
                Ok(cleared)
            })
            .await?;
        drop(_execution);
        if coordinated {
            self.turns.settle_detached_requests().await?;
            self.turns.dispatch_agent_operations().await;
        }
        Ok(cleared)
    }
}
