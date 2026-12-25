use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use super::BoundSession;
use crate::turns::session_gate::{RunAdmission, SessionGate};
#[cfg(test)]
use agent_protocol::AgentInterruptParams;
use agent_protocol::{
    AgentContext, AgentHarness, AgentInputParams, AgentRunParams, AgentRunSettlement,
    AgentSessionContext, KeyedLocks, NodeEnvironment,
};
use talos_agent::ProviderInstanceKey;
use talos_agent_api::AgentTurnRef;
use talos_config::Config;
use talos_error::{ErrorCode, TalosError, TalosResult};
use tokio::sync::{oneshot, watch};
use tokio_util::sync::CancellationToken;

use super::{ExecutionCapabilities, LocalResourceBinder};
use crate::timeline::TimelineEventService;

pub(crate) use super::recovery::{durable_state_with, read_events_from, read_payload_from};

type TurnKey = (ProviderInstanceKey, String, String);
pub(super) type Preflight<T> = TalosResult<TalosResult<T>>;

#[derive(Clone)]
pub(super) struct ActiveTimelineStream {
    pub(super) execution_id: u64,
    pub(super) admitted_through: u64,
    pub(super) identity: AgentTurnRef,
    pub(super) session: AgentSessionContext,
    pub(super) terminal_commit_tx: watch::Sender<bool>,
}

pub(super) fn next_execution_id() -> u64 {
    static NEXT_EXECUTION_ID: AtomicU64 = AtomicU64::new(1);
    NEXT_EXECUTION_ID.fetch_add(1, Ordering::Relaxed)
}

pub(crate) fn session_instance_key(session: &AgentSessionContext) -> ProviderInstanceKey {
    ProviderInstanceKey::for_session(session.provider_kind, session.bound_agent_id.as_deref())
}

pub(super) fn invalid_request() -> TalosError {
    TalosError::new(ErrorCode::InvalidRequest, "Agent request is invalid")
}

pub(super) fn execution_unavailable() -> TalosError {
    TalosError::new(
        ErrorCode::ServiceUnavailable,
        "Execution runtime is unavailable",
    )
}

/// Unified Turn execution and delivery driver. `SessionGate` alone grants or rejects
/// local Session admission and maintenance reservations; this driver executes Turns
/// through `AgentHarness`, records committed timeline events, and settles usage.
#[derive(Clone)]
pub(crate) struct AgentExecutionDriver {
    pub(super) session_gate: SessionGate,
    pub(crate) session_owner: Arc<RwLock<Option<talos_run_control::SessionOwner>>>,
    pub(crate) peer_id: Arc<RwLock<Option<String>>>,
    pub(crate) execution_store: Option<Arc<talos_store::SqliteExecutionStore>>,
    pub(crate) harnesses: Option<crate::agents::InstanceHarnesses>,
    pub(crate) management_targets: Option<Arc<HashSet<ProviderInstanceKey>>>,
    pub(crate) config: Option<Arc<RwLock<Config>>>,
    pub(crate) worktrees: Option<Arc<crate::workspace::WorktreeService>>,
    pub(crate) resource_binder: Option<LocalResourceBinder>,
    pub(crate) environment: Option<Arc<dyn NodeEnvironment>>,
    pub(crate) message_queue: crate::turns::queue::SessionMessageQueueService,
    pub(crate) queue_dispatch: crate::turns::queue::Dispatches,
    pub(crate) send_gates: Arc<KeyedLocks>,
    pub(super) stopped: CancellationToken,
    pub(super) active: Arc<Mutex<HashSet<TurnKey>>>,
    pub(super) cleanup_failure: Arc<Mutex<Option<TalosError>>>,
    pub(crate) event_service: Arc<TimelineEventService>,
    pub(crate) sessions: Arc<crate::sessions::SessionService>,
    delivery_streams: Arc<Mutex<HashMap<String, ActiveTimelineStream>>>,
    delivery_tasks: tokio_util::task::TaskTracker,
    remote_observation_stop: CancellationToken,
    pub(crate) child_observer: Arc<OnceLock<std::sync::Weak<super::TurnService>>>,
    #[cfg(all(
        test,
        any(
            feature = "acp-codex",
            feature = "acp-antigravity",
            feature = "acp-pi",
            feature = "acp-claude"
        )
    ))]
    pub(super) product_attached: Arc<std::sync::atomic::AtomicBool>,
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) test_faults: Option<Arc<crate::test_support::runtime::TestExecutionFaults>>,
}

impl AgentExecutionDriver {
    pub(crate) fn new(
        capabilities: ExecutionCapabilities,
        event_service: Arc<TimelineEventService>,
        sessions: Arc<crate::sessions::SessionService>,
    ) -> Self {
        let queue_limit = capabilities.config.as_ref().map_or(10, |cfg| {
            cfg.read()
                .expect("Execution config lock")
                .agent
                .message_queue
                .max_messages_per_session
        });
        let session_gate = capabilities.session_gate.clone().unwrap_or_else(|| {
            if let Some(cfg) = &capabilities.config {
                let data_dir = cfg
                    .read()
                    .expect("Execution config lock")
                    .talos_paths()
                    .data_dir
                    .clone();
                SessionGate::new(data_dir.join("execution-admission"))
            } else {
                SessionGate::ephemeral()
            }
        });
        #[cfg(any(test, feature = "test-support"))]
        let message_queue = capabilities.message_queue.clone().unwrap_or_else(|| {
            crate::turns::queue::SessionMessageQueueService::new(queue_limit)
                .expect("validated queue capacity")
        });
        #[cfg(not(any(test, feature = "test-support")))]
        let message_queue = crate::turns::queue::SessionMessageQueueService::new(queue_limit)
            .expect("validated queue capacity");
        Self {
            session_gate,
            session_owner: Arc::new(RwLock::new(capabilities.session_owner)),
            peer_id: Arc::new(RwLock::new(capabilities.peer_id)),
            execution_store: capabilities.execution_store,
            harnesses: capabilities.harnesses,
            management_targets: capabilities.management_targets,
            config: capabilities.config,
            worktrees: capabilities.worktrees,
            resource_binder: capabilities.resource_binder,
            environment: capabilities.environment,
            message_queue,
            queue_dispatch: Default::default(),
            send_gates: Default::default(),
            stopped: CancellationToken::new(),
            active: Arc::new(Mutex::new(HashSet::new())),
            cleanup_failure: Arc::new(Mutex::new(None)),
            event_service,
            sessions,
            delivery_streams: Arc::new(Mutex::new(HashMap::new())),
            delivery_tasks: tokio_util::task::TaskTracker::new(),
            remote_observation_stop: CancellationToken::new(),
            child_observer: Default::default(),
            #[cfg(all(
                test,
                any(
                    feature = "acp-codex",
                    feature = "acp-antigravity",
                    feature = "acp-pi",
                    feature = "acp-claude"
                )
            ))]
            product_attached: Arc::new(std::sync::atomic::AtomicBool::new(true)),
            #[cfg(any(test, feature = "test-support"))]
            test_faults: capabilities.test_faults,
        }
    }

    #[cfg(test)]
    pub(crate) fn restarted_copy(&self, event_service: Arc<TimelineEventService>) -> Self {
        Self {
            session_gate: self.session_gate.clone(),
            session_owner: self.session_owner.clone(),
            peer_id: self.peer_id.clone(),
            execution_store: self.execution_store.clone(),
            harnesses: self.harnesses.clone(),
            management_targets: self.management_targets.clone(),
            config: self.config.clone(),
            worktrees: self.worktrees.clone(),
            resource_binder: self.resource_binder.clone(),
            environment: self.environment.clone(),
            message_queue: self.message_queue.clone(),
            queue_dispatch: self.queue_dispatch.clone(),
            send_gates: self.send_gates.clone(),
            stopped: CancellationToken::new(),
            active: Default::default(),
            cleanup_failure: Default::default(),
            event_service,
            sessions: self.sessions.clone(),
            delivery_streams: Default::default(),
            delivery_tasks: tokio_util::task::TaskTracker::new(),
            remote_observation_stop: CancellationToken::new(),
            child_observer: self.child_observer.clone(),
            #[cfg(all(
                test,
                any(
                    feature = "acp-codex",
                    feature = "acp-antigravity",
                    feature = "acp-pi",
                    feature = "acp-claude"
                )
            ))]
            product_attached: self.product_attached.clone(),
            #[cfg(any(test, feature = "test-support"))]
            test_faults: self.test_faults.clone(),
        }
    }

    #[cfg(all(
        test,
        any(
            feature = "acp-codex",
            feature = "acp-antigravity",
            feature = "acp-pi",
            feature = "acp-claude"
        )
    ))]
    pub(crate) fn disable_product_delivery(&self) {
        self.product_attached.store(false, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) async fn submit_input(
        &self,
        params: AgentInputParams,
    ) -> TalosResult<agent_protocol::AgentAdmission> {
        let peer = self.peer_id();
        self.admit_input(params, peer.as_deref()).await?
    }

    #[cfg(test)]
    pub(crate) async fn interrupt(
        &self,
        params: AgentInterruptParams,
    ) -> TalosResult<talos_agent_api::AgentInterruptOutcome> {
        let peer = self.require_peer_id()?;
        self.interrupt_turn(params, &peer).await
    }

    pub(crate) fn session_gate(&self) -> &SessionGate {
        &self.session_gate
    }

    pub(crate) fn set_session_owner(&self, owner: talos_run_control::SessionOwner) {
        *self.session_owner.write().expect("session owner lock") = Some(owner);
    }

    pub(crate) fn session_owner_opt(&self) -> Option<talos_run_control::SessionOwner> {
        self.session_owner
            .read()
            .expect("session owner lock")
            .clone()
    }

    pub(crate) fn set_peer_id(&self, peer_id: String) {
        *self.peer_id.write().expect("peer id lock") = Some(peer_id);
    }

    pub(crate) fn peer_id(&self) -> Option<String> {
        self.peer_id.read().expect("peer id lock").clone()
    }

    pub(crate) fn require_peer_id(&self) -> TalosResult<String> {
        self.peer_id().ok_or_else(execution_unavailable)
    }

    pub(crate) fn supports_binding_refresh(&self) -> bool {
        self.environment.is_some()
            && self.execution_store.is_some()
            && self.peer_id().is_some()
            && (self.harnesses.is_some() || self.management_targets.is_some())
    }

    pub(crate) fn begin_delivery_drain(&self) {
        self.remote_observation_stop.cancel();
        self.delivery_tasks.close();
    }

    pub(super) fn delivery_is_stopping(&self) -> bool {
        self.remote_observation_stop.is_cancelled()
    }

    pub(crate) fn stop(&self) {
        self.stopped.cancel();
    }

    pub(crate) fn ensure_active(&self) -> TalosResult<()> {
        if self.stopped.is_cancelled() {
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Execution entry has stopped.",
            ));
        }
        Ok(())
    }

    fn ensure_accepting(&self) -> TalosResult<()> {
        if self.delivery_is_stopping() {
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Product execution delivery is stopping.",
            ));
        }
        Ok(())
    }

    pub(super) fn track_admission(
        &self,
    ) -> TalosResult<tokio_util::task::task_tracker::TaskTrackerToken> {
        self.ensure_accepting()?;
        let admission = self.delivery_tasks.token();
        self.ensure_accepting()?;
        Ok(admission)
    }

    pub(crate) async fn drain_delivery(&self) {
        self.begin_delivery_drain();
        self.delivery_tasks.wait().await;
    }

    pub(super) fn delivery_stop(&self) -> CancellationToken {
        self.remote_observation_stop.clone()
    }

    pub(crate) fn spawn_delivery(
        &self,
        future: impl std::future::Future<Output = ()> + Send + 'static,
    ) {
        self.delivery_tasks.spawn(future);
    }

    pub(crate) fn has_delivery_stream(&self, session_id: &str) -> bool {
        self.delivery_streams
            .lock()
            .expect("active Timeline stream lock")
            .contains_key(session_id)
    }

    pub(crate) fn harness(&self, key: &ProviderInstanceKey) -> TalosResult<Arc<dyn AgentHarness>> {
        self.harnesses
            .as_ref()
            .ok_or_else(execution_unavailable)?
            .harness(key)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn execution_store(&self) -> TalosResult<&Arc<talos_store::SqliteExecutionStore>> {
        self.execution_store
            .as_ref()
            .ok_or_else(execution_unavailable)
    }

    pub(crate) fn config(&self) -> TalosResult<&Arc<RwLock<Config>>> {
        self.config.as_ref().ok_or_else(execution_unavailable)
    }

    pub(crate) fn default_binder(&self) -> LocalResourceBinder {
        self.resource_binder
            .clone()
            .unwrap_or_else(|| Arc::new(|_| Box::pin(async { Ok(Box::new(()) as Box<dyn Send>) })))
    }

    pub(crate) fn check_management_target(&self, key: &ProviderInstanceKey) -> TalosResult<()> {
        if self
            .management_targets
            .as_ref()
            .is_some_and(|targets| targets.contains(key))
        {
            return Ok(());
        }
        self.harness(key).map(drop)
    }

    pub(crate) fn with_queue_write<T>(
        &self,
        operation: impl FnOnce() -> TalosResult<T>,
    ) -> TalosResult<T> {
        self.session_gate.with_queue_write(|| {
            self.ensure_active()?;
            operation()
        })
    }

    pub(crate) fn subagent_limit(&self, context: &AgentContext) -> Option<std::num::NonZeroU32> {
        matches!(
            context.tree_identity,
            talos_types::SessionTreeIdentity::Subagent { .. }
        )
        .then(|| {
            self.config()
                .ok()
                .map(|cfg| {
                    cfg.read()
                        .expect("Execution config lock")
                        .agent
                        .subagent_admission
                        .max_active_turns
                })
                .unwrap_or_else(|| std::num::NonZeroU32::new(8).expect("nonzero"))
        })
    }

    pub(crate) fn subagent_depth(&self) -> usize {
        self.config()
            .ok()
            .map(|cfg| {
                cfg.read()
                    .expect("Execution config lock")
                    .agent
                    .subagent_admission
                    .max_depth
                    .get()
            })
            .unwrap_or(2)
    }

    pub(crate) fn subagent_store(
        &self,
        root: &AgentSessionContext,
        children: &[agent_protocol::ChildSession],
    ) -> TalosResult<Arc<talos_store::SqliteExecutionStore>> {
        self.ensure_active()?;
        self.session_gate.check_owner(root, None)?;
        for child in children {
            let session = AgentSessionContext {
                session_id: child.subagent.session_id.clone(),
                provider_kind: child.provider_kind,
                bound_agent_id: child.bound_agent_id.clone(),
                definition: None,
                workspace: root.workspace.clone(),
            };
            self.session_gate.check_owner(&session, None)?;
        }
        self.execution_store.clone().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Execution Session journal is unavailable.",
            )
        })
    }

    pub(crate) fn authorize_queue(&self, session: &AgentSessionContext) -> TalosResult<()> {
        self.ensure_active()?;
        self.check_management_target(&session_instance_key(session))?;
        self.session_gate.read(session)?;
        Ok(())
    }

    pub(crate) fn current_queue_binding(&self, binding: &Arc<BoundSession>) -> bool {
        self.session_gate.ensure_current(binding).is_ok()
    }

    pub(crate) fn queue_binding(&self, id: &str) -> Option<Arc<BoundSession>> {
        self.session_gate.active_binding(id).ok()
    }

    pub(crate) fn restore_queue_binding(
        &self,
        rejected: &Arc<BoundSession>,
        previous: &Arc<BoundSession>,
    ) {
        self.session_gate.restore_binding(rejected, previous);
    }

    pub(crate) fn check_session_binding(
        &self,
        session: &AgentSessionContext,
        binding: &BoundSession,
    ) -> TalosResult<()> {
        self.ensure_active()?;
        let trusted = &binding.context.session;
        if binding.owner.is_some()
            || session.provider_kind != trusted.provider_kind
            || session.bound_agent_id != trusted.bound_agent_id
            || session.workspace.workspace_id != trusted.workspace.workspace_id
            || session.workspace.user_id != trusted.workspace.user_id
            || session.session_id != trusted.session_id
        {
            return Err(TalosError::authorization_denied());
        }
        Ok(())
    }

    pub(crate) fn reuse_or_bind_session(
        &self,
        context: AgentContext,
        peer: &str,
    ) -> TalosResult<Arc<BoundSession>> {
        let session = &context.session;
        if let Ok(current) = self.session_gate.active_binding(&session.session_id) {
            self.check_session_binding(session, &current)?;
            return Ok(current);
        }
        self.bind_session(context, peer)
    }

    pub(crate) fn resolve_session_workspace(
        &self,
        session: &AgentSessionContext,
    ) -> TalosResult<talos_config::EffectiveWorkspace> {
        let Some(cfg) = &self.config else {
            return Ok(session.workspace.clone());
        };
        let config = cfg.read().expect("Execution config lock");
        match &session.bound_agent_id {
            None => config
                .resolve_workspace(&session.workspace.workspace_id, &session.workspace.user_id),
            Some(agent_id) => {
                let scope = config
                    .agent
                    .agents
                    .iter()
                    .find(|definition| definition.id.trim() == agent_id)
                    .map_or(talos_config::AgentWorkspaceScope::User, |definition| {
                        definition.workspace_scope
                    });
                config.resolve_scoped_agent_workspace(
                    &session.workspace.workspace_id,
                    &session.workspace.user_id,
                    agent_id,
                    scope,
                )
            }
        }
    }

    pub(crate) fn bind_session(
        &self,
        mut context: AgentContext,
        peer: &str,
    ) -> TalosResult<Arc<BoundSession>> {
        self.ensure_active()?;
        if uuid::Uuid::parse_str(peer).is_err() || context.session.session_id.is_empty() {
            return Err(invalid_request());
        }
        self.check_management_target(&session_instance_key(&context.session))?;
        context.session.workspace = self.resolve_session_workspace(&context.session)?;
        self.bind_resolved_session(context, peer)
    }

    pub(super) fn bind_resolved_session(
        &self,
        mut context: AgentContext,
        peer: &str,
    ) -> TalosResult<Arc<BoundSession>> {
        context.turn_id.clear();
        context.history_cursor = None;
        context.model = None;
        self.session_gate.bind_session(BoundSession {
            context,
            peer: peer.to_owned(),
            owner: None,
        })
    }

    pub(crate) fn validate_local_session(
        &self,
        mut session: AgentSessionContext,
        require_live_harness: bool,
    ) -> TalosResult<AgentSessionContext> {
        self.ensure_active()?;
        if session.session_id.is_empty()
            || session
                .bound_agent_id
                .as_deref()
                .is_some_and(|agent_id| agent_id.trim().is_empty())
        {
            return Err(invalid_request());
        }
        let key = session_instance_key(&session);
        if require_live_harness {
            self.harness(&key)?;
        } else if self.management_targets.is_some() || self.execution_store.is_none() {
            self.check_management_target(&key)?;
        }
        self.session_gate.check_owner(&session, None)?;
        session.workspace = self.resolve_session_workspace(&session)?;
        Ok(session)
    }

    pub(crate) fn child_parent(
        &self,
        caller: &AgentSessionContext,
        peer: &str,
    ) -> TalosResult<Arc<BoundSession>> {
        let binding = self.session_gate.active_binding(&caller.session_id)?;
        self.check_session_binding(caller, &binding)?;
        if binding.peer != peer {
            return Err(TalosError::authorization_denied());
        }
        Ok(binding)
    }

    pub(crate) fn active_caller_peer(
        &self,
        session: &AgentSessionContext,
        caller: &talos_types::AgentCaller,
    ) -> TalosResult<String> {
        let state = self.session_gate.read(session)?;
        if state.active_turn.as_ref() != Some(&caller.turn_ref()) {
            return Err(TalosError::authorization_denied());
        }
        state
            .coordinator_id
            .ok_or_else(TalosError::authorization_denied)
    }

    #[cfg(test)]
    pub(crate) async fn start(
        &self,
        identity: AgentTurnRef,
        prepare: impl std::future::Future<Output = TalosResult<AgentRunParams>>,
    ) -> TalosResult<oneshot::Receiver<TalosResult<AgentRunSettlement>>> {
        self.start_with_hook(identity, prepare, None).await
    }

    pub(crate) async fn start_with_hook(
        &self,
        identity: AgentTurnRef,
        prepare: impl std::future::Future<Output = TalosResult<AgentRunParams>>,
        before_commit: Option<super::TurnBeforeCommit>,
    ) -> TalosResult<oneshot::Receiver<TalosResult<AgentRunSettlement>>> {
        self.start_turn_run(
            identity,
            RunAdmission::NewTurn,
            None,
            None,
            before_commit,
            prepare,
        )
        .await
    }

    pub(crate) async fn start_with_admission(
        &self,
        identity: AgentTurnRef,
        admission: RunAdmission,
        prepare: impl std::future::Future<Output = TalosResult<AgentRunParams>>,
    ) -> TalosResult<oneshot::Receiver<TalosResult<AgentRunSettlement>>> {
        self.start_turn_run(identity, admission, None, None, None, prepare)
            .await
    }

    pub(crate) async fn start_bound(
        &self,
        binding: &Arc<BoundSession>,
        mut params: AgentRunParams,
        bind: LocalResourceBinder,
        before_commit: Option<super::TurnBeforeCommit>,
    ) -> TalosResult<oneshot::Receiver<TalosResult<AgentRunSettlement>>> {
        if params.context.session.session_id != binding.context.session.session_id
            || params.context.turn_id.is_empty()
            || params.intent != agent_protocol::AgentRunIntent::Start
        {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Invalid bound Session Turn.",
            ));
        }
        params.context = AgentContext {
            turn_id: params.context.turn_id,
            history_cursor: Some(
                self.durable_state(&binding.context.session)
                    .await?
                    .history_cursor,
            ),
            ..binding.context.clone()
        };
        params.validate()?;
        let identity = params.context.identity();
        self.start_turn_run(
            identity,
            RunAdmission::NewTurn,
            Some(binding),
            Some(bind),
            before_commit,
            async { Ok(params) },
        )
        .await
    }

    pub(crate) async fn compact(
        &self,
        identity: AgentTurnRef,
        prepare: impl std::future::Future<Output = TalosResult<AgentContext>>,
    ) -> TalosResult<TalosResult<()>> {
        self.compact_run(identity, prepare).await
    }

    pub(crate) fn terminal_commit_waiter(
        &self,
        identity: &AgentTurnRef,
    ) -> Option<watch::Receiver<bool>> {
        self.delivery_streams
            .lock()
            .expect("active Timeline stream lock")
            .get(&identity.session_id)
            .filter(|active| active.identity == *identity)
            .map(|active| active.terminal_commit_tx.subscribe())
    }

    #[cfg(test)]
    pub(crate) fn has_active_turn(&self, identity: &AgentTurnRef) -> bool {
        self.session_gate.is_turn_active(identity)
            || self
                .delivery_streams
                .lock()
                .expect("active Timeline stream lock")
                .get(&identity.session_id)
                .is_some_and(|active| active.identity == *identity)
    }

    pub(crate) async fn wait_for_terminal_commit(
        mut waiter: watch::Receiver<bool>,
    ) -> TalosResult<()> {
        loop {
            if *waiter.borrow_and_update() {
                return Ok(());
            }
            waiter.changed().await.map_err(|_| {
                TalosError::internal(
                    "Agent Timeline writer stopped before terminal settlement became durable",
                )
            })?;
        }
    }

    pub(crate) async fn admit_running_input(
        &self,
        session: &talos_store::session::SessionRecord,
        params: AgentInputParams,
    ) -> TalosResult<()> {
        self.ensure_active()?;
        let scope = self.sessions.build_agent_session_context(session).await?;
        let identity = params.identity.clone();
        self.admit_input(params, self.peer_id().as_deref())
            .await??
            .permit
            .consume()
            .await?;
        if let Err(error) = self.deliver_events(&scope).await {
            self.report_warning(&identity, error).await;
        }
        Ok(())
    }

    pub(super) async fn wait_for_admission(&self, session: &str) {
        self.session_gate.wait_for_admission(session).await;
    }

    pub(super) fn register_stream(&self, stream: ActiveTimelineStream) {
        let mut streams = self
            .delivery_streams
            .lock()
            .expect("active Timeline stream lock");
        streams.insert(stream.identity.session_id.clone(), stream);
    }

    pub(super) fn remove_stream(&self, stream: &ActiveTimelineStream) {
        let mut streams = self
            .delivery_streams
            .lock()
            .expect("active Timeline stream lock");
        if streams
            .get(&stream.identity.session_id)
            .is_some_and(|current| current.execution_id == stream.execution_id)
        {
            streams.remove(&stream.identity.session_id);
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) async fn seed_waiting_marker(
        &self,
        identity: &AgentTurnRef,
        peer: &str,
    ) -> TalosResult<()> {
        let store = self.execution_store()?;
        let scope = store
            .session_scope(&identity.session_id)
            .await?
            .expect("fixture Session");
        let state = store.execution_state(&scope).await?.expect("fixture state");
        assert_eq!(
            store.active_turn_state(&identity.session_id).await?,
            Some((
                identity.clone(),
                talos_agent_api::ActiveTurnState::WaitingForInput
            ))
        );
        let mut reservation = self.session_gate.reserve(
            &scope,
            identity,
            peer,
            &state.history_cursor,
            RunAdmission::NewTurn,
        )?;
        reservation.consuming(identity)?;
        self.session_gate.cleaned(identity)
    }
}
