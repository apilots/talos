use std::sync::Arc;

use agent_protocol::KeyedLocks;
use talos_agent_api::AgentTurnRef;
use talos_error::TalosResult;
use talos_store::session::SessionRecord;
use talos_types::SessionInfo;

use super::queue::QueueRoute;
use super::AgentExecutionDriver;
use crate::ServiceResult;
use crate::TalosService;

#[derive(Clone)]
pub(crate) struct TurnService {
    pub(crate) execution: AgentExecutionDriver,
    pub(crate) message_queue: QueueRoute,
    pub(super) execution_gate: Arc<KeyedLocks>,
    pub(super) reconcile_locks: Arc<KeyedLocks>,
    session_owner: Arc<std::sync::RwLock<Option<talos_run_control::SessionOwner>>>,
}

impl TurnService {
    pub(crate) async fn project_fork_history(
        &self,
        child: &SessionRecord,
        cutoff: i64,
    ) -> TalosResult<()> {
        let context = self
            .execution
            .sessions
            .build_agent_session_context(child)
            .await?;
        self.execution.deliver_through(&context, Some(cutoff)).await
    }

    pub(crate) async fn clear_session_with_hook(
        &self,
        session: SessionRecord,
        expected: talos_types::SessionHistoryCursor,
        before_clear: Option<super::MaintenanceBeforeCommit>,
    ) -> TalosResult<SessionInfo> {
        let context = self
            .execution
            .sessions
            .build_agent_session_context(&session)
            .await?;
        self.execution
            .maintain_session(
                context,
                expected,
                super::SessionMaintenance::Clear,
                before_clear,
            )
            .await?;
        let record = self.execution.sessions.resolve_settings(session).await?;
        self.execution.sessions.session_info(&record).await
    }

    pub(crate) async fn retire_session(
        &self,
        session: &SessionRecord,
        expected: talos_types::SessionHistoryCursor,
    ) -> TalosResult<()> {
        let context = self
            .execution
            .sessions
            .build_agent_session_context(session)
            .await?;
        self.execution
            .maintain_session(context, expected, super::SessionMaintenance::Retire, None)
            .await
    }

    pub(crate) async fn form_dream_memory(
        &self,
        params: agent_protocol::DreamMemoryParams,
    ) -> TalosResult<agent_protocol::DreamMemoryResult> {
        self.execution.form_dream_memory(params).await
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
            .execution
            .sessions
            .build_agent_session_context(binding)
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
            .execution
            .fork_session_history(agent_protocol::AgentSessionForkParams {
                source: source.clone(),
                target,
                at_turn_id,
            })
            .await?;
        self.execution
            .sessions
            .insert_forked_session(binding, &source, child_exists, child_id, copied_through)
            .await
    }

    pub(crate) async fn session_send(
        &self,
        session: &SessionRecord,
        request: talos_types::SessionSendRequest,
    ) -> TalosResult<talos_types::SessionSendResponse> {
        let context = self
            .execution
            .sessions
            .build_prepared_agent_context(session, AgentTurnRef::new(&session.id, ""), None)
            .await?;
        let owner = self.execution.sessions.workspace_user_id(session).await?;
        self.execution
            .session_send_command(context, owner, request)
            .await
    }

    /// The journal reader may discover subagent children. Keep the link
    /// weak so background delivery cannot retain a stopped product runtime.
    pub(crate) fn shared(self) -> Arc<Self> {
        let service = Arc::new(self);
        assert!(service
            .execution
            .child_observer
            .set(Arc::downgrade(&service))
            .is_ok());
        service
    }

    pub(crate) fn begin_execution_drain(&self) {
        self.execution.begin_delivery_drain();
    }

    pub(crate) async fn drain_execution_delivery(&self) {
        self.execution.drain_delivery().await;
    }

    /// Assemble turn policy around the existing execution driver and its shared dependencies.
    pub fn new(execution: AgentExecutionDriver, execution_gate: Arc<KeyedLocks>) -> Self {
        let session_owner = execution.session_owner.clone();
        Self {
            message_queue: QueueRoute::new(),
            execution,
            execution_gate,
            reconcile_locks: Arc::new(KeyedLocks::default()),
            session_owner,
        }
    }

    pub(crate) fn message_queue_service(&self) -> &super::queue::SessionMessageQueueService {
        &self.execution.message_queue
    }

    pub(crate) fn with_queue_write<T>(
        &self,
        operation: impl FnOnce() -> TalosResult<T>,
    ) -> TalosResult<T> {
        self.execution.with_queue_write(operation)
    }

    pub(crate) fn notify_queue(&self, session_id: &str) {
        self.execution.notify_queue(session_id);
    }

    pub(crate) fn supports_binding_refresh(&self) -> bool {
        self.execution.supports_binding_refresh()
    }

    pub(crate) fn is_management_only(&self) -> bool {
        self.execution.management_targets.is_some()
    }

    pub(crate) fn require_peer_id(&self) -> TalosResult<String> {
        self.execution.require_peer_id()
    }

    pub(crate) fn validate_local_session(
        &self,
        session: agent_protocol::AgentSessionContext,
        require_live_harness: bool,
    ) -> TalosResult<agent_protocol::AgentSessionContext> {
        self.execution
            .validate_local_session(session, require_live_harness)
    }

    pub(crate) fn authorize_queue(
        &self,
        session: &agent_protocol::AgentSessionContext,
    ) -> TalosResult<()> {
        self.execution.authorize_queue(session)
    }

    pub(crate) async fn durable_state(
        &self,
        session: &agent_protocol::AgentSessionContext,
    ) -> TalosResult<agent_protocol::SessionExecutionState> {
        self.execution.durable_state(session).await
    }

    pub(crate) fn reuse_or_bind_session(
        &self,
        context: agent_protocol::AgentContext,
        peer: &str,
    ) -> TalosResult<Arc<super::BoundSession>> {
        self.execution.reuse_or_bind_session(context, peer)
    }

    pub(crate) fn bind_session(
        &self,
        context: agent_protocol::AgentContext,
        peer: &str,
    ) -> TalosResult<Arc<super::BoundSession>> {
        self.execution.bind_session(context, peer)
    }

    pub(crate) fn default_binder(&self) -> super::LocalResourceBinder {
        self.execution.default_binder()
    }

    pub(crate) fn active_caller_peer(
        &self,
        session: &agent_protocol::AgentSessionContext,
        caller: &talos_types::AgentCaller,
    ) -> TalosResult<String> {
        self.execution.active_caller_peer(session, caller)
    }

    pub(crate) fn child_parent(
        &self,
        caller: &agent_protocol::AgentSessionContext,
        peer: &str,
    ) -> TalosResult<Arc<super::BoundSession>> {
        self.execution.child_parent(caller, peer)
    }

    pub(crate) async fn start_bound_input(
        &self,
        binding: &Arc<super::BoundSession>,
        bind: &super::QueueResourceBinder,
        input: talos_types::AgentUserInput,
        origin: Option<talos_types::AutomationTurnOrigin>,
        queued_message_id: Option<&str>,
        before_commit: Option<super::TurnBeforeCommit>,
    ) -> TalosResult<talos_types::StartTurnResponse> {
        self.execution
            .submit_local_input(
                binding,
                bind,
                input,
                origin,
                super::queue::LocalInputSource::Queue(queued_message_id),
                before_commit,
            )
            .await
    }

    pub(crate) async fn lock_queue_dispatch(
        &self,
        session_id: &str,
    ) -> super::queue::QueueDispatchLock {
        self.execution.lock_queue_dispatch(session_id).await
    }

    pub(crate) async fn dispatch_user_queue_if_head(
        &self,
        binding: &Arc<super::BoundSession>,
        bind: &super::QueueResourceBinder,
    ) -> TalosResult<bool> {
        self.execution
            .dispatch_user_queue_if_head(binding, bind)
            .await
    }

    pub(crate) fn set_session_owner(&self, owner: talos_run_control::SessionOwner) {
        *self.session_owner.write().expect("session owner lock") = Some(owner.clone());
        self.execution.set_session_owner(owner);
    }

    pub(crate) fn session_owner(&self) -> Option<talos_run_control::SessionOwner> {
        self.session_owner
            .read()
            .expect("session owner lock")
            .clone()
    }

    pub(crate) fn pin_session(
        &self,
        session_id: &str,
    ) -> TalosResult<Option<talos_run_control::SessionLease>> {
        self.session_owner()
            .map(|owner| owner.pin(session_id))
            .transpose()
    }

    #[cfg(test)]
    pub(crate) fn is_turn_execution_active(&self, identity: &AgentTurnRef) -> bool {
        self.execution.has_active_turn(identity)
    }

    pub(crate) fn session_gate(&self) -> &super::session_gate::SessionGate {
        self.execution.session_gate()
    }

    pub(crate) fn uses_native_sessions(&self, session: &SessionRecord) -> bool {
        let key = talos_agent::ProviderInstanceKey::for_session(
            session.provider_kind,
            session.bound_agent_id.as_deref(),
        );
        self.execution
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
            .execution
            .session_gate()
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
            .execution
            .session_gate()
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
}
