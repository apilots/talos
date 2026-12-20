//! One host owns admission, Session fencing and reconciliation for every transport.
use agent_protocol::NodeAuth;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use subtle::ConstantTimeEq;
use talos_config::Config;
use talos_error::{ErrorCode, TalosError, TalosResult};
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use agent_protocol::{AgentHarness, AgentInterruptParams, AgentRunExecution};

#[path = "execution_admission.rs"]
mod admission;
#[path = "execution_environment.rs"]
mod environment;
#[path = "execution_state.rs"]
mod execution_state;
#[path = "rpc.rs"]
pub(crate) mod rpc;
#[path = "session_gate.rs"]
mod session_gate;

pub type ResourceGuardFuture = agent_protocol::AgentFuture<'static, TalosResult<Box<dyn Send>>>;
pub(crate) type QueueResourceBinder = Arc<
    dyn Fn(&NodeAuth, &agent_protocol::AgentSessionContext, &str) -> ResourceGuardFuture
        + Send
        + Sync,
>;
pub type LocalResourceBinder = Arc<
    dyn Fn(&NodeAuth, &agent_protocol::AgentSessionContext) -> ResourceGuardFuture + Send + Sync,
>;
type TurnKey = (String, String, String);

// The outer result is a preflight status. The inner result is the Harness
// payload. A library caller observes both as domain errors.
type Preflight<T> = TalosResult<TalosResult<T>>;

enum SessionMaintenance {
    Clear,
    Retire,
    Close,
}

pub type ManagedDesktopAdmission = Arc<
    dyn Fn(
            agent_protocol::RegistrationAdmission,
            CancellationToken,
        ) -> agent_protocol::AgentFuture<'static, TalosResult<()>>
        + Send
        + Sync,
>;

use crate::agent::session::BoundSession;

struct ActiveInterrupt {
    harness: Arc<dyn AgentHarness>,
    cleanup_confirmed: bool,
}

#[derive(Clone, PartialEq, Eq)]
enum AuthorizationOwner {
    Host,
    User(String),
}

#[derive(Clone)]
struct Lease {
    node_id: String,
    token_hash: [u8; 32],
    owner: AuthorizationOwner,
    deadline: watch::Sender<Instant>,
    revoked: CancellationToken,
}

impl Lease {
    fn account(&self) -> Option<&str> {
        match &self.owner {
            AuthorizationOwner::Host => None,
            AuthorizationOwner::User(user) => Some(user),
        }
    }

    fn expired(&self) -> bool {
        self.owner != AuthorizationOwner::Host && *self.deadline.borrow() <= Instant::now()
    }

    async fn ended(&self) {
        if self.owner == AuthorizationOwner::Host {
            self.revoked.cancelled().await;
            return;
        }
        let mut deadline = self.deadline.subscribe();
        loop {
            let expires_at = *deadline.borrow_and_update();
            tokio::select! {
                biased;
                _ = self.revoked.cancelled() => return,
                changed = deadline.changed() => { if changed.is_err() { return; } },
                _ = tokio::time::sleep_until(expires_at) => return,
            }
        }
    }
}
/// Serves a node's existing Harness instances without owning product state.
#[derive(Clone)]
pub struct WorkerExecution {
    pub(crate) management_agents: Option<Arc<std::collections::HashSet<String>>>,
    pub(crate) automation_mutations: Arc<tokio::sync::RwLock<()>>,
    pub(crate) automation:
        Arc<std::sync::OnceLock<crate::agent::automation::SessionAutomationService>>,
    automation_lease:
        Arc<Mutex<Option<tokio::sync::watch::Receiver<Option<super::AgentNodeLeaseUpdate>>>>>,
    #[cfg(feature = "test-support")]
    queue_delivery: Option<Arc<dyn Fn(bool) -> TalosResult<()> + Send + Sync>>,
    pub(crate) message_queue: crate::agent::message_queue::SessionMessageQueueService,
    pub(crate) queue_dispatch: crate::agent::message_queue::Dispatches,
    node_id: String,
    session_gate: session_gate::SessionGate,
    pub(crate) execution_store: Option<Arc<talos_agent_store::WorkerExecutionStore>>,
    pub(crate) environment: Option<Arc<dyn agent_protocol::WorkerEnvironment>>,
    registration_revoked: Option<Arc<dyn Fn() + Send + Sync>>,
    pub(crate) delivery_drain:
        Option<Arc<crate::session_delivery_drain::SessionDeliveryDrainState>>,
    managed_desktop_admission: Option<ManagedDesktopAdmission>,
    config: Arc<std::sync::RwLock<Config>>,
    router: talos_agent::AgentRouter,
    lease: Arc<Mutex<Option<Lease>>>,
    blocked_registration: Arc<Mutex<Option<[u8; 32]>>>,
    local_auth: Arc<Mutex<Option<Lease>>>,
    active: Arc<Mutex<HashMap<TurnKey, AuthorizationOwner>>>,
    cleanup_failure: Arc<Mutex<Option<TalosError>>>,
    pub(crate) session_owner: talos_run_control::SessionOwner,
}

impl WorkerExecution {
    pub(crate) fn automation_auth(&self, owner: &str) -> Option<NodeAuth> {
        let current = self.automation_lease.lock().expect("lease observer");
        let update = current.as_ref()?.borrow();
        let lease = update.as_ref()?;
        (lease.owner_user_id == owner && lease.deadline > Instant::now())
            .then(|| lease.auth.clone())
    }
    pub(crate) fn has_queued_messages(&self) -> bool {
        self.message_queue.has_messages()
    }

    pub(crate) fn with_queue_write<T>(
        &self,
        auth: &NodeAuth,
        operation: impl FnOnce() -> TalosResult<T>,
    ) -> TalosResult<T> {
        self.session_gate.with_queue_write(|| {
            self.authorize(auth)?;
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
                .expect("Worker config lock")
                .agent
                .subagent_admission
                .max_active_turns
        })
    }
    pub(crate) fn subagent_store(
        &self,
        auth: &NodeAuth,
        root: &agent_protocol::AgentSessionContext,
        children: &[agent_protocol::ChildSession],
    ) -> TalosResult<(Arc<talos_agent_store::WorkerExecutionStore>, Option<String>)> {
        let lease = self.authorize(auth)?;
        self.harness(&root.agent_id)?;
        self.session_gate.check_owner(root, lease.account())?;
        for child in children {
            let session = agent_protocol::AgentSessionContext {
                session_id: child.subagent.session_id.clone(),
                agent_id: child.agent_id.clone(),
                definition: None,
                workspace: root.workspace.clone(),
            };
            self.session_gate.check_owner(&session, lease.account())?;
        }
        let store = self.execution_store.clone().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Worker Session journal is unavailable.",
            )
        })?;
        Ok((store, lease.account().map(str::to_owned)))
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

    pub(crate) fn delivery_limits(&self) -> talos_config::SessionDeliveryConfig {
        self.config
            .read()
            .expect("Worker config lock")
            .agent
            .session_delivery
    }

    pub(crate) fn authorize_queue(
        &self,
        auth: &NodeAuth,
        session: &agent_protocol::AgentSessionContext,
    ) -> TalosResult<Option<String>> {
        let account = self.authorized_account(auth)?;
        self.check_management_agent(&session.agent_id)?;
        self.session_gate.read(session)?;
        Ok(account)
    }

    pub(crate) fn current_queue_binding(&self, binding: &Arc<BoundSession>) -> bool {
        self.session_gate.ensure_current(binding).is_ok()
    }

    pub(crate) fn check_session_binding(
        &self,
        auth: &NodeAuth,
        session: &agent_protocol::AgentSessionContext,
        binding: &BoundSession,
    ) -> TalosResult<()> {
        let trusted = &binding.context.session;
        if self.authorize(auth)?.account() != binding.owner.as_deref()
            || session.agent_id != trusted.agent_id
            || session.workspace.workspace_id != trusted.workspace.workspace_id
            || session.workspace.user_id != trusted.workspace.user_id
            || session.session_id != trusted.session_id
        {
            return Err(unauthenticated());
        }
        Ok(())
    }

    // A scan or a definition edit must not replace the policy held by an
    // active Turn or invalidate a queued message prepared more recently.
    pub(crate) fn automation_binding(
        &self,
        auth: &NodeAuth,
        context: agent_protocol::AgentContext,
        peer: &str,
    ) -> TalosResult<Arc<BoundSession>> {
        let session = &context.session;
        if let Ok(current) = self.session_gate.active_binding(&session.session_id) {
            self.check_session_binding(auth, session, &current)?;
            return Ok(current);
        }
        self.bind_session(auth, context, peer)
    }

    /// Resolve trusted Session policy even when the Session has no Turn yet.
    pub fn bind_session(
        &self,
        auth: &NodeAuth,
        mut context: agent_protocol::AgentContext,
        peer: &str,
    ) -> TalosResult<Arc<BoundSession>> {
        let lease = self.authorize(auth)?;
        if uuid::Uuid::parse_str(peer).is_err() || context.session.session_id.is_empty() {
            return Err(invalid_request());
        }
        self.check_management_agent(&context.session.agent_id)?;
        let config = self.config.read().expect("Worker config lock");
        context.session.workspace = config.resolve_workspace(
            &context.session.workspace.workspace_id,
            &context.session.workspace.user_id,
        )?;
        self.bind_resolved_session(context, peer, &lease)
    }

    fn bind_resolved_session(
        &self,
        mut context: agent_protocol::AgentContext,
        peer: &str,
        lease: &Lease,
    ) -> TalosResult<Arc<BoundSession>> {
        context.turn_id.clear();
        context.history_cursor = None;
        context.model = None;
        self.session_gate.bind_session(BoundSession {
            context,
            peer: peer.to_owned(),
            owner: lease.account().map(str::to_owned),
        })
    }

    /// Bind the existing typed Harness API to this host's authorization and
    /// causal gate. Shares state with remote ingress; never opens a listener.
    pub(crate) fn local_harness(
        &self,
        agent_id: String,
        auth: NodeAuth,
        coordinator_id: String,
        bind: LocalResourceBinder,
    ) -> TalosResult<Arc<dyn AgentHarness>> {
        if self.authorize(&auth)?.owner != AuthorizationOwner::Host
            || uuid::Uuid::parse_str(&coordinator_id).is_err()
        {
            return Err(unauthenticated());
        }
        self.check_management_agent(&agent_id)?;
        Ok(Arc::new(execution_state::LocalAgentHarness {
            host: self.clone(),
            bind,
            agent_id,
            auth,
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
            .expect("Worker config lock")
            .talos_paths()
            .data_dir
            .clone();
        let queue_limit = config
            .read()
            .expect("Worker config lock")
            .agent
            .message_queue
            .max_messages_per_session;
        Self {
            #[cfg(feature = "test-support")]
            queue_delivery: None,
            management_agents: None,
            message_queue: crate::agent::message_queue::SessionMessageQueueService::new(
                queue_limit,
            )
            .expect("validated Worker queue capacity"),
            queue_dispatch: Default::default(),
            automation_mutations: Default::default(),
            automation: Default::default(),
            automation_lease: Default::default(),
            session_gate: session_gate::SessionGate::new(
                data_dir.join("worker/execution-admission"),
            ),
            session_owner: talos_run_control::SessionOwner::new(
                data_dir.join("worker/session-locks"),
                talos_error::SessionOwnerKind::Server,
            ),
            node_id,
            execution_store: None,
            environment: None,
            registration_revoked: None,
            delivery_drain: None,
            managed_desktop_admission: None,
            config,
            router: talos_agent::AgentRouter::new(harnesses),
            lease: Arc::new(Mutex::new(None)),
            blocked_registration: Default::default(),
            local_auth: Arc::new(Mutex::new(None)),
            active: Arc::new(Mutex::new(HashMap::new())),
            cleanup_failure: Arc::new(Mutex::new(None)),
        }
    }

    /// Reproduce the causal marker for a fixture that wrote its waiting
    /// checkpoint directly to the journal instead of executing a provider.
    #[cfg(feature = "test-support")]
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

    #[cfg(feature = "test-support")]
    pub fn test_harness(
        self,
        agent_id: String,
        queue: crate::agent::message_queue::SessionMessageQueueService,
        store: Arc<talos_agent_store::WorkerExecutionStore>,
        delivery: Arc<dyn Fn(bool) -> TalosResult<()> + Send + Sync>,
    ) -> TalosResult<Arc<dyn AgentHarness>> {
        self.test_automation_harness(agent_id, queue, store, delivery)
            .map(|(h, _)| h)
    }

    #[cfg(feature = "test-support")]
    pub fn test_automation_harness(
        self,
        agent_id: String,
        queue: crate::agent::message_queue::SessionMessageQueueService,
        store: Arc<talos_agent_store::WorkerExecutionStore>,
        delivery: Arc<dyn Fn(bool) -> TalosResult<()> + Send + Sync>,
    ) -> TalosResult<(
        Arc<dyn AgentHarness>,
        crate::agent::automation::test_support::AutomationWorker,
    )> {
        let mut worker = self.with_execution_store(store);
        worker.message_queue = queue;
        worker.queue_delivery = Some(delivery);
        let auth = NodeAuth {
            node_id: worker.node_id.clone(),
            token: uuid::Uuid::new_v4().to_string(),
        };
        worker.install_local_auth(&auth)?;
        let peer = uuid::Uuid::new_v4().to_string();
        let client = worker.local_harness(
            agent_id,
            auth.clone(),
            peer.clone(),
            Arc::new(|_, _| Box::pin(async { Ok(Box::new(()) as Box<dyn Send>) })),
        )?;
        Ok((
            client,
            crate::agent::automation::test_support::AutomationWorker::new(worker, auth, peer),
        ))
    }

    /// The host supplies its journal for per-Session crash recovery.
    #[must_use]
    pub(crate) fn with_execution_store(
        mut self,
        store: Arc<talos_agent_store::WorkerExecutionStore>,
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

    pub(crate) fn authorize_caller(&self, auth: &NodeAuth) -> TalosResult<()> {
        self.authorize(auth).map(|_| ())
    }

    pub(crate) fn authorized_account(&self, auth: &NodeAuth) -> TalosResult<Option<String>> {
        Ok(match self.authorize(auth)?.owner {
            AuthorizationOwner::Host => None,
            AuthorizationOwner::User(user) => Some(user),
        })
    }

    fn authorize(&self, auth: &NodeAuth) -> TalosResult<Lease> {
        let lease = self.authorize_transport(auth)?;
        self.authorize_admission(&lease)?;
        Ok(lease)
    }

    fn authorize_transport(&self, auth: &NodeAuth) -> TalosResult<Lease> {
        if auth.token.is_empty() {
            return Err(unauthenticated());
        }
        let actual: [u8; 32] = Sha256::digest(auth.token.as_bytes()).into();
        if let Some(local) = self
            .local_auth
            .lock()
            .expect("Local authorization lock poisoned")
            .as_ref()
        {
            if auth.node_id == local.node_id
                && bool::from(actual.ct_eq(&local.token_hash))
                && !local.revoked.is_cancelled()
            {
                return Ok(local.clone());
            }
        }
        let lease = self
            .lease
            .lock()
            .expect("Agent lease lock poisoned")
            .clone()
            .ok_or_else(unauthenticated)?;
        if auth.node_id != lease.node_id
            || !bool::from(actual.ct_eq(&lease.token_hash))
            || lease.revoked.is_cancelled()
            || lease.expired()
        {
            return Err(unauthenticated());
        }
        Ok(lease)
    }

    /// Share the Worker-owned route publication with every ingress.
    #[must_use]
    pub(crate) fn with_router(mut self, router: talos_agent::AgentRouter) -> Self {
        self.router = router;
        self
    }

    pub(crate) fn harness(&self, agent_id: &str) -> TalosResult<Arc<dyn AgentHarness>> {
        self.router.harness(agent_id)
    }

    fn prepare_interrupt(
        &self,
        auth: &NodeAuth,
        params: &AgentInterruptParams,
        peer: &str,
    ) -> TalosResult<Option<ActiveInterrupt>> {
        self.authorize(auth)?;
        let local = self
            .active
            .lock()
            .expect("Agent active lock poisoned")
            .contains_key(&(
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
        auth: &NodeAuth,
        caller: &agent_protocol::AgentSessionContext,
        peer: &str,
    ) -> TalosResult<Arc<BoundSession>> {
        let binding = self.session_gate.active_binding(&caller.session_id)?;
        self.check_session_binding(auth, caller, &binding)?;
        if binding.peer != peer {
            return Err(TalosError::authorization_denied());
        }
        Ok(binding)
    }

    pub(crate) fn subagent_depth(&self) -> usize {
        self.config
            .read()
            .expect("Worker config lock")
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
        auth: &NodeAuth,
        params: AgentInterruptParams,
        peer: &str,
    ) -> TalosResult<talos_agent_api::AgentInterruptOutcome> {
        let prepared = self.prepare_interrupt(auth, &params, peer)?;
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

    /// Attach the Worker desktop check to the existing registration fence.
    #[must_use]
    pub(crate) fn with_managed_desktop_admission(
        mut self,
        admission: ManagedDesktopAdmission,
    ) -> Self {
        self.managed_desktop_admission = Some(admission);
        self
    }

    /// Hosts attach node-local authorization cancellation to the existing lease lifecycle.
    #[must_use]
    pub(crate) fn with_registration_revocation_hook(
        mut self,
        hook: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        self.registration_revoked = Some(hook);
        self
    }

    #[must_use]
    pub(crate) fn with_delivery_drain(
        mut self,
        drain: Arc<crate::session_delivery_drain::SessionDeliveryDrainState>,
    ) -> Self {
        self.delivery_drain = Some(drain);
        self
    }

    pub(crate) fn notify_session_idle(&self, session_id: &str) {
        if let Some(drain) = &self.delivery_drain {
            drain.notify_session_ready(session_id);
        }
    }

    pub(crate) fn clear_registration(&self) {
        if let Some(previous) = self.lease.lock().expect("Agent lease lock poisoned").take() {
            previous.revoked.cancel();
            if let Some(revoked) = &self.registration_revoked {
                revoked();
            }
        }
    }

    /// A protected host credential permits the host's already-authorized users.
    /// It is never advertised or sent through the cloud registration connection.
    pub(crate) fn install_local_auth(&self, auth: &NodeAuth) -> TalosResult<()> {
        if auth.node_id != self.node_id || auth.token.is_empty() {
            return Err(invalid_request());
        }
        let lease = Lease {
            node_id: auth.node_id.clone(),
            token_hash: Sha256::digest(auth.token.as_bytes()).into(),
            owner: AuthorizationOwner::Host,
            deadline: watch::channel(Instant::now()).0,
            revoked: CancellationToken::new(),
        };
        if let Some(previous) = self
            .local_auth
            .lock()
            .expect("Local authorization lock poisoned")
            .replace(lease)
        {
            previous.revoked.cancel();
        }
        Ok(())
    }

    pub(crate) fn clear_local_auth(&self) {
        if let Some(previous) = self
            .local_auth
            .lock()
            .expect("Local authorization lock poisoned")
            .take()
        {
            previous.revoked.cancel();
        }
    }

    fn authorize_admission(&self, lease: &Lease) -> TalosResult<()> {
        if lease.revoked.is_cancelled()
            || (lease.owner != AuthorizationOwner::Host
                && self
                    .blocked_registration
                    .lock()
                    .expect("Registration admission lock")
                    .as_ref()
                    == Some(&lease.token_hash))
        {
            return Err(TalosError::new(
                ErrorCode::ResourceExpired,
                "Computer registration is being removed.",
            ));
        }
        Ok(())
    }

    #[must_use]
    pub fn with_environment(
        mut self,
        environment: Arc<dyn agent_protocol::WorkerEnvironment>,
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
fn unauthenticated() -> TalosError {
    TalosError::new(ErrorCode::Unauthenticated, "Agent node lease is invalid")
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
