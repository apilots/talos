use std::sync::Arc;

use agent_protocol::{AgentInputParams, KeyedLocks};
use talos_agent_api::AgentTurnRef;
use talos_error::TalosResult;
use talos_store::session::SessionRecord;
use talos_types::SessionInfo;

use super::queue::TurnQueue;
use super::{DeliveryTracker, ExecutionCapabilities, ExecutionCore};
use crate::sessions::SessionService;
use crate::timeline::TimelineEventService;
use crate::{ServiceResult, TalosService};

#[derive(Clone)]
pub(crate) struct TurnService {
    pub(crate) core: ExecutionCore,
    pub(crate) delivery: DeliveryTracker,
    pub(crate) queue: TurnQueue,
    pub(crate) sessions: Arc<SessionService>,
    pub(super) send_gates: Arc<KeyedLocks>,
    pub(crate) execution_gate: Arc<KeyedLocks>,
    pub(super) reconcile_locks: Arc<KeyedLocks>,
}

impl TurnService {
    /// Assemble Turn orchestration around focused execution, delivery, and queue owners.
    pub(crate) fn new(
        capabilities: ExecutionCapabilities,
        event_service: Arc<TimelineEventService>,
        sessions: Arc<SessionService>,
        execution_gate: Arc<KeyedLocks>,
    ) -> Self {
        let (core, message_queue) = ExecutionCore::from_capabilities(capabilities);
        Self {
            core,
            delivery: DeliveryTracker::new(event_service),
            queue: TurnQueue::new(message_queue),
            sessions,
            send_gates: Arc::new(KeyedLocks::default()),
            execution_gate,
            reconcile_locks: Arc::new(KeyedLocks::default()),
        }
    }

    #[cfg(test)]
    pub(crate) fn restarted_copy(&self, event_service: Arc<TimelineEventService>) -> Self {
        let mut core = self.core.clone();
        core.stopped = tokio_util::sync::CancellationToken::new();
        Self {
            core,
            delivery: self.delivery.restarted(event_service),
            queue: self.queue.clone(),
            sessions: self.sessions.clone(),
            send_gates: self.send_gates.clone(),
            execution_gate: self.execution_gate.clone(),
            reconcile_locks: self.reconcile_locks.clone(),
        }
    }

    pub(crate) async fn project_fork_history(
        &self,
        child: &SessionRecord,
        cutoff: i64,
    ) -> TalosResult<()> {
        let context = self.sessions.build_agent_session_context(child).await?;
        self.deliver_through(&context, Some(cutoff)).await
    }

    pub(crate) async fn clear_session_with_hook(
        &self,
        session: SessionRecord,
        expected: talos_types::SessionHistoryCursor,
        before_clear: Option<super::MaintenanceBeforeCommit>,
    ) -> TalosResult<SessionInfo> {
        let context = self.sessions.build_agent_session_context(&session).await?;
        self.maintain_session(
            context,
            expected,
            super::SessionMaintenance::Clear,
            before_clear,
        )
        .await?;
        let record = self.sessions.resolve_settings(session).await?;
        self.sessions.session_info(&record).await
    }

    pub(crate) async fn retire_session(
        &self,
        session: &SessionRecord,
        expected: talos_types::SessionHistoryCursor,
    ) -> TalosResult<()> {
        let context = self.sessions.build_agent_session_context(session).await?;
        self.maintain_session(context, expected, super::SessionMaintenance::Retire, None)
            .await
    }

    pub(crate) async fn fork_session_history(
        &self,
        binding: &SessionRecord,
        source_session_id: &str,
        child_exists: bool,
        child_id: &str,
        at_turn_id: String,
    ) -> TalosResult<(SessionRecord, i64)> {
        let context = self.sessions.build_agent_session_context(binding).await?;
        let source = agent_protocol::AgentSessionContext {
            session_id: source_session_id.to_owned(),
            ..context.clone()
        };
        let target = agent_protocol::AgentSessionContext {
            session_id: child_id.to_owned(),
            ..context
        };
        let copied_through = self
            .core
            .fork_session_history(agent_protocol::AgentSessionForkParams {
                source: source.clone(),
                target,
                at_turn_id,
            })
            .await?;
        self.sessions
            .insert_forked_session(binding, &source, child_exists, child_id, copied_through)
            .await
    }

    pub(crate) async fn session_send(
        &self,
        session: &SessionRecord,
        request: talos_types::SessionSendRequest,
    ) -> TalosResult<talos_types::SessionSendResponse> {
        let context = self
            .sessions
            .build_prepared_agent_context(session, AgentTurnRef::new(&session.id, ""), None)
            .await?;
        let owner = self.sessions.workspace_user_id(session).await?;
        self.session_send_command(context, owner, request).await
    }

    pub(crate) async fn admit_running_input(
        &self,
        session: &SessionRecord,
        params: AgentInputParams,
    ) -> TalosResult<()> {
        self.core.ensure_active()?;
        let scope = self.sessions.build_agent_session_context(session).await?;
        let identity = params.identity.clone();
        self.admit_input(params, self.core.peer_id().as_deref())
            .await??
            .permit
            .consume()
            .await?;
        if let Err(error) = self.deliver_events(&scope).await {
            self.report_warning(&identity, error).await;
        }
        Ok(())
    }

    pub(crate) fn stop(&self) {
        self.core.stop();
    }

    pub(crate) fn begin_execution_drain(&self) {
        self.delivery.begin_drain();
    }

    pub(crate) async fn drain_execution_delivery(&self) {
        self.delivery.drain().await;
    }

    #[cfg(test)]
    pub(crate) async fn submit_input(
        &self,
        params: AgentInputParams,
    ) -> TalosResult<agent_protocol::AgentAdmission> {
        let peer = self.core.peer_id();
        self.admit_input(params, peer.as_deref()).await?
    }

    #[cfg(test)]
    pub(crate) async fn interrupt(
        &self,
        params: agent_protocol::AgentInterruptParams,
    ) -> TalosResult<talos_agent_api::AgentInterruptOutcome> {
        let peer = self.core.require_peer_id()?;
        self.interrupt_turn(params, &peer).await
    }

    #[cfg(test)]
    pub(crate) fn is_turn_execution_active(&self, identity: &AgentTurnRef) -> bool {
        self.core.session_gate.is_turn_active(identity)
            || self.delivery.has_stream_for_turn(identity)
    }

    pub(crate) fn session_gate(&self) -> &super::session_gate::SessionGate {
        &self.core.session_gate
    }

    pub(crate) fn pin_session(
        &self,
        session_id: &str,
    ) -> TalosResult<Option<talos_run_control::SessionLease>> {
        self.core.pin_session(session_id)
    }

    pub(crate) fn uses_native_sessions(&self, session: &SessionRecord) -> bool {
        let key = talos_agent::ProviderInstanceKey::for_session(
            session.provider_kind,
            session.bound_agent_id.as_deref(),
        );
        self.core
            .harness(&key)
            .is_ok_and(|harness| harness.capabilities().native_sessions)
    }

    pub(crate) async fn run_session_maintenance<T, F, Fut>(
        &self,
        session_id: &str,
        operation: F,
    ) -> TalosResult<T>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = TalosResult<T>>,
    {
        let reservation = self
            .core
            .session_gate
            .reserve_maintenance_ingress(session_id)?;
        let token = reservation.token();
        super::session_gate::with_maintenance_token(token, async move {
            let _reservation = reservation;
            operation().await
        })
        .await
    }

    pub(crate) async fn run_fork_maintenance<T, F, Fut>(
        &self,
        first_id: &str,
        second_id: &str,
        operation: F,
    ) -> TalosResult<T>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = TalosResult<T>>,
    {
        let (first, second) = self
            .core
            .session_gate
            .reserve_maintenance_pair(first_id, second_id)?;
        let token = first.token();
        super::session_gate::with_maintenance_token(token, async move {
            let _reservations = (first, second);
            operation().await
        })
        .await
    }

    pub(crate) async fn run_when_session_idle<T, F, Fut>(
        &self,
        session_id: &str,
        operation: F,
    ) -> TalosResult<Option<T>>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = TalosResult<T>>,
    {
        match self.run_session_maintenance(session_id, operation).await {
            Ok(value) => Ok(Some(value)),
            Err(error) if error.is_code(talos_error::ErrorCode::ActiveTurnRunning) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

impl TalosService {
    pub async fn form_dream_memory(
        &self,
        params: agent_protocol::DreamMemoryParams,
    ) -> ServiceResult<agent_protocol::DreamMemoryResult> {
        self.turns.core.form_dream_memory(params).await
    }

    pub async fn generate_session_title(
        &self,
        params: agent_protocol::AgentSessionTitleParams,
    ) -> ServiceResult<Option<agent_protocol::AgentSessionTitleResult>> {
        self.turns.core.generate_session_title(params).await
    }

    pub async fn read_session_execution_state(
        &self,
        session: agent_protocol::AgentSessionContext,
    ) -> ServiceResult<Option<agent_protocol::SessionExecutionState>> {
        self.turns.core.read_session_execution_state(session).await
    }
}
