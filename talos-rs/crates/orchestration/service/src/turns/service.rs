use std::sync::Arc;

use agent_protocol::{AgentInputParams, KeyedLocks};
use talos_agent_api::AgentTurnRef;
use talos_error::TalosResult;
use talos_store::session::{SessionBinding, SessionRecord};
use talos_types::SessionInfo;

use super::queue::TurnQueue;
use super::{DeliveryTracker, ExecutionCapabilities, ExecutionCore};
use crate::sessions::SessionService;
use crate::timeline::TimelineEventService;
use crate::{ServiceResult, TalosService};

#[derive(Clone)]
pub(crate) struct TurnService {
    #[cfg(not(any(test, feature = "test-support")))]
    pub(super) core: ExecutionCore,
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) core: ExecutionCore,
    #[cfg(test)]
    pub(crate) test_runtime: crate::test_support::runtime::TestRuntimeSlot,
    pub(super) attachment: Option<super::ExecutionAttachment>,
    pub(super) llm_provider_router: Option<Arc<dyn talos_llm_provider::LlmProviderRouter>>,
    pub(crate) routines:
        Arc<std::sync::OnceLock<std::sync::Weak<crate::automation::SessionAutomationService>>>,
    pub(super) title_locks: Arc<KeyedLocks>,
    pub(crate) delivery: DeliveryTracker,
    #[cfg(not(any(test, feature = "test-support")))]
    pub(super) queue: TurnQueue,
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) queue: TurnQueue,
    pub(crate) sessions: Arc<SessionService>,
    pub(super) send_gates: Arc<KeyedLocks>,
    pub(crate) execution_gate: Arc<KeyedLocks>,
    pub(super) reconcile_locks: Arc<KeyedLocks>,
    pub(super) reconciliation_after: Arc<tokio::sync::Mutex<Option<String>>>,
}

impl TurnService {
    pub(super) fn routine_service(
        &self,
    ) -> Option<Arc<crate::automation::SessionAutomationService>> {
        self.routines.get()?.upgrade()
    }
    pub(crate) async fn while_running<T>(
        &self,
        operation: impl std::future::Future<Output = TalosResult<T>>,
    ) -> TalosResult<T> {
        crate::service::while_running(&self.core.stopped, operation).await
    }

    /// Assemble Turn orchestration around focused execution, delivery, and queue owners.
    pub(crate) fn new(
        capabilities: ExecutionCapabilities,
        event_service: Arc<TimelineEventService>,
        sessions: Arc<SessionService>,
        execution_gate: Arc<KeyedLocks>,
    ) -> Self {
        let attachment = capabilities.live_attachment().map(|(host, _)| host);
        let (core, message_queue, llm_provider_router) =
            capabilities.into_runtime(sessions.ownership.clone());
        Self {
            core,
            #[cfg(test)]
            test_runtime: Default::default(),
            attachment,
            llm_provider_router,
            routines: Default::default(),
            title_locks: Default::default(),
            delivery: DeliveryTracker::new(event_service),
            queue: TurnQueue::new(message_queue),
            sessions,
            send_gates: Arc::new(KeyedLocks::default()),
            execution_gate,
            reconcile_locks: Arc::new(KeyedLocks::default()),
            reconciliation_after: Default::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn restarted_copy(&self, event_service: Arc<TimelineEventService>) -> Self {
        let mut core = self.core.clone();
        core.stopped = tokio_util::sync::CancellationToken::new();
        Self {
            core,
            test_runtime: self.test_runtime.clone(),
            attachment: self.attachment.clone(),
            llm_provider_router: self.llm_provider_router.clone(),
            routines: self.routines.clone(),
            title_locks: self.title_locks.clone(),
            delivery: self.delivery.restarted(event_service),
            queue: self.queue.clone(),
            sessions: self.sessions.clone(),
            send_gates: self.send_gates.clone(),
            execution_gate: self.execution_gate.clone(),
            reconcile_locks: self.reconcile_locks.clone(),
            reconciliation_after: Default::default(),
        }
    }

    pub(crate) async fn project_fork_history(
        &self,
        child: &SessionRecord,
        cutoff: i64,
    ) -> TalosResult<()> {
        let context = self
            .sessions
            .build_agent_session_context(&child.binding())
            .await?;
        self.deliver_through(&context, Some(cutoff)).await
    }

    /// Only a mutating owner may finish an orphan before verifying idleness.
    pub(crate) async fn ensure_session_idle(
        &self,
        record: &SessionBinding,
    ) -> TalosResult<(
        agent_protocol::AgentSessionContext,
        talos_types::SessionHistoryCursor,
    )> {
        let session = self.sessions.build_agent_session_context(record).await?;
        let cursor = self
            .core
            .read_session_execution_state(session.clone())
            .await?
            .map(agent_protocol::SessionExecutionState::into_idle_cursor)
            .transpose()?
            .unwrap_or_default();
        Ok((session, cursor))
    }

    pub(crate) async fn close_session(&self, session: SessionBinding) -> TalosResult<()> {
        let service = self.clone();
        // A disconnected client must not release ownership while Provider cleanup is running.
        super::await_admission(self.delivery.track_admission()?, async move {
            let id = &session.id;
            let _owner = service.pin_session(id)?;
            service
                .run_session_maintenance(id, || async {
                    let _execution = service
                        .execution_gate
                        .for_key(talos_types::LOCAL_COMPUTER_ID)
                        .read_owned()
                        .await;
                    service.sessions.ensure_execution_supported(id).await?;
                    service.reconcile_session_if_needed(id).await?;
                    let (context, cursor) = service.ensure_session_idle(&session).await?;
                    service
                        .execution()
                        .maintain_session(context, cursor, super::SessionMaintenance::Close, None)
                        .await
                })
                .await
        })
        .await
    }

    pub(crate) async fn clear_session_with_hook(
        &self,
        session: SessionBinding,
        expected: talos_types::SessionHistoryCursor,
        before_clear: Option<super::MaintenanceBeforeCommit>,
    ) -> TalosResult<SessionInfo> {
        let context = self.sessions.build_agent_session_context(&session).await?;
        self.execution()
            .maintain_session(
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
        session: &SessionBinding,
        expected: talos_types::SessionHistoryCursor,
    ) -> TalosResult<()> {
        let context = self.sessions.build_agent_session_context(session).await?;
        self.execution()
            .maintain_session(context, expected, super::SessionMaintenance::Retire, None)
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
        let context = self
            .sessions
            .build_agent_session_context(&binding.binding())
            .await?;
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
            .fork_session_history(source.clone(), target, at_turn_id)
            .await?;
        self.sessions
            .insert_forked_session(binding, &source, child_exists, child_id, copied_through)
            .await
    }

    pub(crate) async fn session_send(
        &self,
        session: &SessionRecord,
        request: talos_types::SessionSendRequest,
        destination: super::tools::send::SendTarget,
    ) -> TalosResult<talos_types::SessionSendResponse> {
        let context = self
            .sessions
            .build_prepared_agent_context(session, AgentTurnRef::new(&session.id, ""), None)
            .await?;
        let owner = self.sessions.workspace_user_id(&session.binding()).await?;
        self.session_send_command(context, owner, request, destination)
            .await
    }

    pub(crate) async fn admit_running_input(
        &self,
        session: &SessionRecord,
        params: AgentInputParams,
    ) -> TalosResult<()> {
        self.core.ensure_active()?;
        let scope = self
            .sessions
            .build_agent_session_context(&session.binding())
            .await?;
        let identity = params.identity.clone();
        self.execution()
            .admit_input(params, self.core.peer_id().as_deref())
            .await??
            .permit
            .consume()
            .await?;
        if let Err(error) = self.deliver_events(&scope).await {
            self.report_warning(&identity, error).await;
        }
        Ok(())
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
        self.execution()
            .admit_input(params, peer.as_deref())
            .await?
    }

    pub(crate) async fn interrupt(
        &self,
        params: agent_protocol::AgentInterruptParams,
    ) -> TalosResult<talos_agent_api::AgentInterruptOutcome> {
        let peer = self.core.require_peer_id()?;
        self.execution().interrupt_turn(params, &peer).await
    }

    #[cfg(test)]
    pub(crate) fn is_turn_execution_active(&self, identity: &AgentTurnRef) -> bool {
        self.core.session_gate.is_turn_active(identity)
            || self.delivery.has_stream_for_turn(identity)
    }

    pub(crate) fn merge_coordinator(&self) -> TalosResult<String> {
        self.core.require_peer_id()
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

    /// A management host may read state but cannot acquire execution resources.
    pub(crate) fn live_resource_binder(&self) -> TalosResult<super::LocalResourceBinder> {
        self.core.ensure_active()?;
        if self.core.is_management_only() {
            return Err(talos_error::TalosError::authorization_denied());
        }
        Ok(self.core.default_binder())
    }

    /// Dedicated Agents resolve their provider through their registered definition.
    pub(crate) fn ensure_session_provider(
        &self,
        provider_kind: talos_types::AgentProviderKind,
        agent: Option<&str>,
    ) -> TalosResult<()> {
        if let Some(id) = agent {
            if id.trim().is_empty() {
                return Err(talos_error::TalosError::new(
                    talos_error::ErrorCode::InvalidRequest,
                    "Agent ID cannot be empty",
                ));
            }
            if self.core.harnesses.is_none() && self.core.management_targets.is_none() {
                return Err(talos_harness::execution_unavailable());
            }
            return Ok(());
        }
        let key = talos_agent::ProviderInstanceKey::Shared(provider_kind);
        if let Some(targets) = &self.core.management_targets {
            if !targets.contains(&key) {
                return Err(talos_error::TalosError::new(
                    talos_error::ErrorCode::ProviderUnavailable,
                    format!("Provider '{provider_kind}' is unavailable on this Computer."),
                ));
            }
            return Ok(());
        }
        self.core.harness(&key).map(drop)
    }

    pub(crate) fn placement_harness(
        &self,
        scope: &agent_protocol::AgentSessionContext,
    ) -> TalosResult<Arc<dyn agent_protocol::AgentHarness>> {
        self.core.harness(&super::session_instance_key(scope))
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

    /// Track the admitted destructive step through Provider settlement and marker persistence.
    /// Dropping the request stops subsequent steps, but cannot release the running step's guards.
    pub(crate) async fn finish_maintenance<T: Send + 'static>(
        &self,
        token: u64,
        operation: impl std::future::Future<Output = TalosResult<T>> + Send + 'static,
    ) -> TalosResult<T> {
        super::await_admission(
            self.delivery.track_admission()?,
            super::session_gate::with_maintenance_token(token, operation),
        )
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
    pub(crate) async fn form_dream_memory(
        &self,
        params: agent_protocol::DreamMemoryParams,
    ) -> ServiceResult<agent_protocol::DreamMemoryResult> {
        self.turns
            .core
            .form_dream_memory(params, self.turns.delivery.track_admission()?)
            .await
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn generate_session_title(
        &self,
        params: agent_protocol::AgentSessionTitleParams,
    ) -> ServiceResult<Option<agent_protocol::AgentSessionTitleResult>> {
        self.turns.generate_session_title(params).await
    }
}
