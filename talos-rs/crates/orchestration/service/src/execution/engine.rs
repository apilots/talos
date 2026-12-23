//! One host owns admission, Session fencing and reconciliation for every entry point.
use std::collections::HashSet;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use talos_config::Config;
use talos_error::{ErrorCode, TalosError, TalosResult};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use agent_protocol::{AgentHarness, AgentInterruptParams, AgentRunExecution};

#[path = "admission.rs"]
mod admission;
#[path = "environment.rs"]
mod environment;
#[path = "session_gate.rs"]
mod session_gate;
#[path = "state.rs"]
mod state;

pub type ResourceGuardFuture = agent_protocol::AgentFuture<'static, TalosResult<Box<dyn Send>>>;
pub(crate) type QueueResourceBinder =
    Arc<dyn Fn(&agent_protocol::AgentSessionContext, &str) -> ResourceGuardFuture + Send + Sync>;
pub type LocalResourceBinder =
    Arc<dyn Fn(&agent_protocol::AgentSessionContext) -> ResourceGuardFuture + Send + Sync>;
type TurnKey = (String, String, String);

// The outer result is a preflight status. The inner result is the Harness
// payload. A library caller observes both as domain errors.
type Preflight<T> = TalosResult<TalosResult<T>>;

enum SessionMaintenance {
    Clear,
    Retire,
    Close,
}

use crate::agent::session::BoundSession;

struct ActiveInterrupt {
    harness: Arc<dyn AgentHarness>,
    cleanup_confirmed: bool,
}

/// Serves a node's existing Harness instances without owning product state.
#[derive(Clone)]
pub struct ExecutionEngine {
    pub(crate) management_agents: Option<Arc<std::collections::HashSet<String>>>,
    pub(crate) automation_mutations: Arc<tokio::sync::RwLock<()>>,
    pub(crate) automation:
        Arc<std::sync::OnceLock<crate::agent::automation::SessionAutomationService>>,
    #[cfg(any(test, feature = "test-support"))]
    queue_delivery: Option<Arc<dyn Fn(bool) -> TalosResult<()> + Send + Sync>>,
    pub(crate) message_queue: crate::agent::message_queue::SessionMessageQueueService,
    pub(crate) send_gates: Arc<agent_protocol::KeyedLocks>,
    pub(crate) queue_dispatch: crate::agent::message_queue::Dispatches,
    node_id: String,
    session_gate: session_gate::SessionGate,
    pub(crate) execution_store: Option<Arc<talos_store::SqliteExecutionStore>>,
    pub(crate) environment: Option<Arc<dyn agent_protocol::NodeEnvironment>>,
    config: Arc<std::sync::RwLock<Config>>,
    worktrees: Option<Arc<crate::workspace::WorktreeService>>,
    router: talos_agent::AgentRouter,
    stopped: CancellationToken,
    active: Arc<Mutex<HashSet<TurnKey>>>,
    cleanup_failure: Arc<Mutex<Option<TalosError>>>,
    pub(crate) session_owner: talos_run_control::SessionOwner,
}

impl ExecutionEngine {
    pub(crate) fn with_queue_write<T>(
        &self,
        operation: impl FnOnce() -> TalosResult<T>,
    ) -> TalosResult<T> {
        self.session_gate.with_queue_write(|| {
            self.ensure_active()?;
            operation()
        })
    }
    pub(crate) fn subagent_limit(
        &self,
        context: &agent_protocol::AgentContext,
    ) -> Option<std::num::NonZeroU32> {
        matches!(
            context.tree_identity,
            talos_types::SessionTreeIdentity::Subagent { .. }
        )
        .then(|| {
            self.config
                .read()
                .expect("Execution config lock")
                .agent
                .subagent_admission
                .max_active_turns
        })
    }
    pub(crate) fn subagent_store(
        &self,
        root: &agent_protocol::AgentSessionContext,
        children: &[agent_protocol::ChildSession],
    ) -> TalosResult<Arc<talos_store::SqliteExecutionStore>> {
        self.ensure_active()?;

        self.session_gate.check_owner(root, None)?;
        for child in children {
            let session = agent_protocol::AgentSessionContext {
                session_id: child.subagent.session_id.clone(),
                agent_id: child.agent_id.clone(),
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

    fn check_management_agent(&self, id: &str) -> TalosResult<()> {
        if self
            .management_agents
            .as_ref()
            .is_some_and(|agents| agents.contains(id))
        {
            return Ok(());
        }
        self.harness(id).map(drop)
    }

    pub(crate) fn authorize_queue(
        &self,
        session: &agent_protocol::AgentSessionContext,
    ) -> TalosResult<()> {
        self.ensure_active()?;
        self.check_management_agent(&session.agent_id)?;
        self.session_gate.read(session)?;
        Ok(())
    }

    pub(crate) fn current_queue_binding(&self, binding: &Arc<BoundSession>) -> bool {
        self.session_gate.ensure_current(binding).is_ok()
    }

    pub(crate) fn check_session_binding(
        &self,
        session: &agent_protocol::AgentSessionContext,
        binding: &BoundSession,
    ) -> TalosResult<()> {
        self.ensure_active()?;
        let trusted = &binding.context.session;
        if binding.owner.is_some()
            || session.agent_id != trusted.agent_id
            || session.workspace.workspace_id != trusted.workspace.workspace_id
            || session.workspace.user_id != trusted.workspace.user_id
            || session.session_id != trusted.session_id
        {
            return Err(TalosError::authorization_denied());
        }
        Ok(())
    }

    // A scan or a definition edit must not replace the policy held by an
    // active Turn or invalidate a queued message prepared more recently.
    pub(crate) fn automation_binding(
        &self,
        context: agent_protocol::AgentContext,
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
        session: &agent_protocol::AgentSessionContext,
    ) -> TalosResult<talos_config::EffectiveWorkspace> {
        let config = self.config.read().expect("Execution config lock");
        let scope = config
            .agent
            .agents
            .iter()
            .find(|definition| definition.id.trim() == session.agent_id)
            .map_or(talos_config::AgentWorkspaceScope::User, |definition| {
                definition.workspace_scope
            });
        config.resolve_scoped_agent_workspace(
            &session.workspace.workspace_id,
            &session.workspace.user_id,
            &session.agent_id,
            scope,
        )
    }

    /// Resolve trusted Session policy even when the Session has no Turn yet.
    pub fn bind_session(
        &self,
        mut context: agent_protocol::AgentContext,
        peer: &str,
    ) -> TalosResult<Arc<BoundSession>> {
        self.ensure_active()?;
        if uuid::Uuid::parse_str(peer).is_err() || context.session.session_id.is_empty() {
            return Err(invalid_request());
        }
        self.check_management_agent(&context.session.agent_id)?;
        context.session.workspace = self.resolve_session_workspace(&context.session)?;
        self.bind_resolved_session(context, peer)
    }

    fn bind_resolved_session(
        &self,
        mut context: agent_protocol::AgentContext,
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

    /// Bind the existing typed Harness API to this host's causal gate.
    /// Shares state with the local execution boundary; never opens a listener.
    pub(crate) fn local_harness(
        &self,
        agent_id: String,
        coordinator_id: String,
        bind: LocalResourceBinder,
    ) -> TalosResult<Arc<dyn AgentHarness>> {
        self.ensure_active()?;
        if uuid::Uuid::parse_str(&coordinator_id).is_err() {
            return Err(invalid_request());
        }
        // The local adapter also serves historical Sessions after Agent removal.
        // Operations requiring a live Agent resolve its Harness at dispatch.
        if self.management_agents.is_some() || self.execution_store.is_none() {
            self.check_management_agent(&agent_id)?;
        }
        Ok(Arc::new(state::LocalAgentHarness {
            host: self.clone(),
            bind,
            agent_id,
            coordinator_id,
        }))
    }

    pub fn new(
        node_id: String,
        config: Arc<std::sync::RwLock<Config>>,
        harnesses: Vec<(String, Arc<dyn AgentHarness>)>,
    ) -> Self {
        let data_dir = config
            .read()
            .expect("Execution config lock")
            .talos_paths()
            .data_dir
            .clone();
        let queue_limit = config
            .read()
            .expect("Execution config lock")
            .agent
            .message_queue
            .max_messages_per_session;
        Self {
            #[cfg(any(test, feature = "test-support"))]
            queue_delivery: None,
            management_agents: None,
            message_queue: crate::agent::message_queue::SessionMessageQueueService::new(
                queue_limit,
            )
            .expect("validated queue capacity"),
            send_gates: Default::default(),
            queue_dispatch: Default::default(),
            automation_mutations: Default::default(),
            automation: Default::default(),
            session_gate: session_gate::SessionGate::new(data_dir.join("execution-admission")),
            session_owner: talos_run_control::SessionOwner::new(
                data_dir.join("session-locks"),
                talos_error::SessionOwnerKind::Server,
            ),
            node_id,
            execution_store: None,
            worktrees: None,
            environment: None,
            config,
            router: talos_agent::AgentRouter::new(harnesses),
            stopped: CancellationToken::new(),
            active: Arc::new(Mutex::new(HashSet::new())),
            cleanup_failure: Arc::new(Mutex::new(None)),
        }
    }

    /// Reproduce the causal marker for a fixture that wrote its waiting
    /// checkpoint directly to the journal instead of executing a provider.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) async fn seed_waiting_marker(
        &self,
        identity: &talos_agent_api::AgentTurnRef,
        peer: &str,
    ) -> TalosResult<()> {
        let store = self.execution_store.as_ref().expect("fixture journal");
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
            session_gate::RunAdmission::NewTurn,
        )?;
        reservation.consuming(identity)?;
        self.session_gate.cleaned(identity)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_harness(
        self,
        agent_id: String,
        queue: crate::agent::message_queue::SessionMessageQueueService,
        store: Arc<talos_store::SqliteExecutionStore>,
        delivery: Arc<dyn Fn(bool) -> TalosResult<()> + Send + Sync>,
    ) -> TalosResult<Arc<dyn AgentHarness>> {
        self.test_automation_harness(agent_id, queue, store, delivery)
            .map(|(h, _)| h)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_automation_harness(
        self,
        agent_id: String,
        queue: crate::agent::message_queue::SessionMessageQueueService,
        store: Arc<talos_store::SqliteExecutionStore>,
        delivery: Arc<dyn Fn(bool) -> TalosResult<()> + Send + Sync>,
    ) -> TalosResult<(
        Arc<dyn AgentHarness>,
        crate::agent::automation::test_support::AutomationHarness,
    )> {
        let mut engine = self.with_execution_store(store);
        engine.message_queue = queue;
        engine.queue_delivery = Some(delivery);
        let peer = uuid::Uuid::new_v4().to_string();
        let client = engine.local_harness(
            agent_id,
            peer.clone(),
            Arc::new(|_| Box::pin(async { Ok(Box::new(()) as Box<dyn Send>) })),
        )?;
        Ok((
            client,
            crate::agent::automation::test_support::AutomationHarness::new(engine, peer),
        ))
    }

    /// The host supplies its journal for per-Session crash recovery.
    #[must_use]
    pub(crate) fn with_execution_store(
        mut self,
        store: Arc<talos_store::SqliteExecutionStore>,
    ) -> Self {
        self.execution_store = Some(store);
        self
    }

    /// Selects the name reported in a refusal when another runtime holds the Session.
    /// Call this before the host admits any session.
    #[must_use]
    pub(crate) fn with_session_policy(mut self, kind: talos_error::SessionOwnerKind) -> Self {
        let root = self.session_owner.root().to_path_buf();
        self.session_owner = talos_run_control::SessionOwner::new(root, kind);
        self
    }

    pub(crate) fn session_owner(&self) -> talos_run_control::SessionOwner {
        self.session_owner.clone()
    }

    pub(crate) fn node_id(&self) -> &str {
        &self.node_id
    }

    pub(crate) fn stopped_token(&self) -> CancellationToken {
        self.stopped.clone()
    }

    pub(crate) fn stop(&self) {
        self.stopped.cancel();
    }

    pub(crate) fn ensure_active(&self) -> TalosResult<()> {
        if self.stopped.is_cancelled() {
            return Err(service_unavailable());
        }
        Ok(())
    }

    /// Share the execution-owned route publication with every ingress.
    #[must_use]
    pub(crate) fn with_runtime_routes(
        mut self,
        router: talos_agent::AgentRouter,
        worktrees: Arc<crate::workspace::WorktreeService>,
    ) -> Self {
        self.worktrees = Some(worktrees);
        self.router = router;
        self
    }

    pub(crate) fn harness(&self, agent_id: &str) -> TalosResult<Arc<dyn AgentHarness>> {
        self.router.harness(agent_id)
    }

    fn prepare_interrupt(
        &self,
        params: &AgentInterruptParams,
        peer: &str,
    ) -> TalosResult<Option<ActiveInterrupt>> {
        self.ensure_active()?;
        let local = self
            .active
            .lock()
            .expect("Agent active lock poisoned")
            .contains(&(
                params.agent_id.clone(),
                params.identity.session_id.clone(),
                params.identity.turn_id.clone(),
            ));
        if local {
            let cleanup_confirmed =
                self.session_gate
                    .authorize_active(&params.agent_id, &params.identity, peer)?;
            Ok(Some(ActiveInterrupt {
                harness: self.harness(&params.agent_id)?,
                cleanup_confirmed,
            }))
        } else {
            Ok(None)
        }
    }

    pub(crate) fn child_parent(
        &self,
        caller: &agent_protocol::AgentSessionContext,
        peer: &str,
    ) -> TalosResult<Arc<BoundSession>> {
        let binding = self.session_gate.active_binding(&caller.session_id)?;
        self.check_session_binding(caller, &binding)?;
        if binding.peer != peer {
            return Err(TalosError::authorization_denied());
        }
        Ok(binding)
    }

    pub(crate) fn subagent_depth(&self) -> usize {
        self.config
            .read()
            .expect("Execution config lock")
            .agent
            .subagent_admission
            .max_depth
            .get()
    }

    pub(crate) fn active_caller_peer(
        &self,
        session: &agent_protocol::AgentSessionContext,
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

    pub(crate) async fn interrupt_typed(
        &self,
        params: AgentInterruptParams,
        peer: &str,
    ) -> TalosResult<talos_agent_api::AgentInterruptOutcome> {
        let prepared = self.prepare_interrupt(&params, peer)?;
        self.finish_interrupt(params, peer, prepared).await
    }

    async fn finish_interrupt(
        &self,
        params: AgentInterruptParams,
        peer: &str,
        prepared: Option<ActiveInterrupt>,
    ) -> TalosResult<talos_agent_api::AgentInterruptOutcome> {
        if let Some(prepared) = prepared {
            prepared.harness.interrupt(params).await.map_err(|error| {
                if !prepared.cleanup_confirmed && error.is_code(ErrorCode::ResourceNotFound) {
                    TalosError::from_source(
                        ErrorCode::RunCleanupUnconfirmed,
                        "Agent Turn cleanup is not confirmed by this node instance",
                        error,
                    )
                } else {
                    error
                }
            })
        } else {
            let _ownership = self.session_owner.pin(&params.identity.session_id)?;
            self.session_gate.confirm_orphan_cleanup(
                &params.agent_id,
                &params.identity,
                peer,
                || !self.session_owner.holds_turn(&params.identity),
            )?;
            // The local journal owns waiting/restarted execution settlement.
            let identity = params.identity.clone();
            let outcome = self.harness(&params.agent_id)?.interrupt(params).await?;
            if outcome == talos_agent_api::AgentInterruptOutcome::Cancelled {
                self.session_owner.release_turn(&identity);
            }
            Ok(outcome)
        }
    }

    async fn shutdown_harness(
        &self,
        agent_id: &str,
        harness: Arc<dyn AgentHarness>,
        timeout: Duration,
    ) -> TalosResult<()> {
        let result = harness.shutdown(timeout).await;
        if result.is_ok() {
            self.router.remove_if_same(agent_id, &harness);
        }
        result
    }

    #[must_use]
    pub fn with_environment(
        mut self,
        environment: Arc<dyn agent_protocol::NodeEnvironment>,
    ) -> Self {
        self.environment = Some(environment);
        self
    }
    async fn history_state(
        &self,
        session: agent_protocol::AgentSessionContext,
    ) -> TalosResult<Option<agent_protocol::SessionExecutionState>> {
        match &self.environment {
            Some(environment) => environment.read_session_execution_state(session).await,
            None => {
                self.harness(&session.agent_id)?
                    .read_session_execution_state(session)
                    .await
            }
        }
    }
}
fn invalid_request() -> TalosError {
    TalosError::new(ErrorCode::InvalidRequest, "Agent request is invalid")
}
fn service_unavailable() -> TalosError {
    TalosError::new(
        ErrorCode::ServiceUnavailable,
        "Execution entry has stopped.",
    )
}
async fn interrupt_disconnected(
    harness: &Arc<dyn AgentHarness>,
    agent_id: &str,
    identity: &talos_agent_api::AgentTurnRef,
) -> TalosResult<()> {
    match harness
        .interrupt(AgentInterruptParams {
            agent_id: agent_id.to_owned(),
            identity: identity.clone(),
        })
        .await
    {
        Err(error) => Err(error),
        Ok(talos_agent_api::AgentInterruptOutcome::CleanupUnconfirmed { .. }) => {
            Err(TalosError::new(
                ErrorCode::RunCleanupUnconfirmed,
                "Disconnected Agent Turn cleanup could not be confirmed",
            ))
        }
        Ok(_) => Ok(()),
    }
}
