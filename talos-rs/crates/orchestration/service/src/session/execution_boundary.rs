use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::session::SessionRecord;

use super::SessionService;

#[derive(Default)]
pub(super) struct SessionExecutionOwnership {
    peer_id: Option<String>,
}

impl SessionExecutionOwnership {
    pub(super) fn with_peer(peer_id: Option<String>) -> Self {
        Self { peer_id }
    }
}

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
        if actor.request_origin.is_remote() && !self.supports_execution(session_id).await? {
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
            faults.maybe_pause_read_state(&session).await;
            if let Some(fault) = &faults.read_state_fault {
                return fault(&session).await;
            }
        }
        if self.execution_store.is_none() && self.environment.is_none() && self.harnesses.is_none()
        {
            return Ok(None);
        }
        let owner = self
            .session_owner
            .read()
            .expect("session owner lock")
            .clone();
        crate::turn::durable_state_with(
            &self.session_gate,
            owner.as_ref(),
            self.execution_store.as_ref(),
            self.environment.as_ref(),
            self.harnesses.as_ref(),
            self.management_targets.is_some(),
            &session,
        )
        .await
        .map(Some)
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

    pub(crate) async fn ensure_execution_supported(&self, session_id: &str) -> TalosResult<()> {
        self.session_store
            .ensure_execution_session(session_id)
            .await?;
        Ok(())
    }

    pub(crate) async fn ensure_session_idle(
        &self,
        record: &SessionRecord,
    ) -> TalosResult<(
        agent_protocol::AgentSessionContext,
        talos_types::SessionHistoryCursor,
    )> {
        let session = self.build_agent_session_context(record).await?;
        let cursor = self
            .read_session_execution_state(session.clone())
            .await?
            .map(agent_protocol::SessionExecutionState::into_idle_cursor)
            .transpose()?
            .unwrap_or_default();
        Ok((session, cursor))
    }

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
        let session = self.build_agent_session_context(record).await?;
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

    pub(crate) async fn read_session_events(
        &self,
        params: agent_protocol::AgentSessionEventsParams,
    ) -> TalosResult<agent_protocol::AgentSessionEventsResult> {
        crate::turn::agent_execution::read_events_from(
            self.execution_store.as_ref(),
            self.environment.as_ref(),
            #[cfg(any(test, feature = "test-support"))]
            self.test_faults.as_ref(),
            params,
        )
        .await
    }

    pub(crate) async fn read_execution_payload(
        &self,
        params: agent_protocol::AgentExecutionPayloadParams,
    ) -> TalosResult<agent_protocol::AgentExecutionPayloadResult> {
        crate::turn::agent_execution::read_payload_from(
            self.execution_store.as_ref(),
            self.environment.as_ref(),
            params,
        )
        .await
    }
}
