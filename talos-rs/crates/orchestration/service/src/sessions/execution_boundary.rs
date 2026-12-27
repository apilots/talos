use talos_error::{ErrorCode, TalosError, TalosResult};
pub(crate) use talos_harness::SessionExecutionOwnership;
use talos_store::session::SessionRecord;

use super::SessionService;

impl SessionService {
    pub(crate) async fn supports_execution(&self, session_id: &str) -> TalosResult<bool> {
        match self.ensure_execution_supported(session_id).await {
            Ok(()) => Ok(true),
            Err(error) if error.is_code(ErrorCode::InvalidRequest) => Ok(false),
            Err(error) => Err(error),
        }
    }

    pub(crate) async fn ensure_product_history_access(
        &self,
        actor: &crate::Actor,
        session_id: &str,
    ) -> TalosResult<()> {
        if actor.request_origin.is_remote()
            && !self.supports_execution(session_id).await?
            && !self.session_store.is_inherited_history(session_id).await?
        {
            return Err(TalosError::new(
                ErrorCode::ResourceNotFound,
                "Session was not found.",
            ));
        }
        Ok(())
    }

    pub(crate) async fn read_session_execution_state(
        &self,
        session: agent_protocol::AgentSessionContext,
    ) -> TalosResult<Option<agent_protocol::SessionExecutionState>> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(faults) = &self.test_faults {
            if let Some(result) = faults.read_override(&session).await {
                return result;
            }
        }
        self.session_gate
            .inspect_session(
                self.execution_store.as_ref(),
                self.environment.is_some(),
                self.management_targets.is_some(),
                &self.stopped,
                &session,
            )
            .await
    }

    pub(crate) async fn product_history_generation(&self, session_id: &str) -> TalosResult<u64> {
        let record = self.load_binding(session_id).await?.ok_or_else(|| {
            TalosError::new(ErrorCode::ResourceNotFound, "Session was not found.")
        })?;
        let context = self.build_agent_session_context(&record).await?;
        Ok(self
            .read_session_execution_state(context)
            .await?
            .map_or(0, |state| state.history_cursor.history_generation))
    }

    pub(crate) async fn ensure_history_supported(
        &self,
        session: &talos_store::session::SessionBinding,
    ) -> TalosResult<()> {
        if session.session_kind == talos_types::SessionKind::Work {
            return Err(TalosError::authorization_denied());
        }
        if self.session_store.is_inherited_history(&session.id).await? {
            return Ok(());
        }
        self.ensure_execution_supported(&session.id).await
    }

    pub(crate) async fn ensure_execution_supported(&self, session_id: &str) -> TalosResult<()> {
        self.session_store
            .ensure_execution_session(session_id)
            .await?;
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn set_coordinator_id(&self, peer_id: String) {
        self.ownership
            .write()
            .expect("Session ownership lock")
            .peer_id = Some(peer_id);
    }

    /// Product projections and replication acknowledgements cannot grant admission.
    /// A different manager may continue only after the authoritative runtime is idle.
    pub(crate) async fn prepare_execution(
        &self,
        record: &SessionRecord,
    ) -> TalosResult<SessionRecord> {
        self.ensure_execution_supported(&record.id).await?;
        let session = self.build_agent_session_context(&record.binding()).await?;
        if let Some(state) = self.read_session_execution_state(session).await? {
            let manager = self
                .ownership
                .read()
                .expect("Session ownership lock")
                .peer_id
                .clone();
            if state.coordinator_id != manager && state.active_turn.is_some() {
                return Err(TalosError::new(
                    ErrorCode::ActiveTurnRunning,
                    "Session has a nonterminal Turn on its execution runtime.",
                ));
            }
        }
        Ok(record.clone())
    }
}
