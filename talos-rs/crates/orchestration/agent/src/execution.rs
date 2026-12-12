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

use crate::{AgentHarness, AgentInterruptParams, AgentRunExecution};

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

pub type ResourceGuardFuture = crate::AgentFuture<'static, TalosResult<Box<dyn Send>>>;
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
    node_id: String,
    session_gate: session_gate::SessionGate,
    execution_store: Option<Arc<talos_store::execution::WorkerExecutionStore>>,
    environment: Option<Arc<dyn agent_protocol::WorkerEnvironment>>,
    registration_revoked: Option<Arc<dyn Fn() + Send + Sync>>,
    managed_desktop_admission: Option<ManagedDesktopAdmission>,
    config: Arc<std::sync::RwLock<Config>>,
    router: crate::AgentRouter,
    lease: Arc<Mutex<Option<Lease>>>,
    blocked_registration: Arc<Mutex<Option<[u8; 32]>>>,
    local_auth: Arc<Mutex<Option<Lease>>>,
    active: Arc<Mutex<HashMap<TurnKey, AuthorizationOwner>>>,
    cleanup_failure: Arc<Mutex<Option<TalosError>>>,
    session_owner: crate::SessionOwner,
}

impl WorkerExecution {
    /// Bind the existing typed Harness API to this host's authorization and
    /// causal gate. Shares state with remote ingress; never opens a listener.
    pub fn local_harness(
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
        self.harness(&agent_id)?;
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
        Self {
            session_gate: session_gate::SessionGate::new(
                data_dir.join("worker/execution-admission"),
            ),
            session_owner: crate::SessionOwner::new(
                data_dir.join("worker/session-locks"),
                talos_error::SessionOwnerKind::Server,
                crate::SessionScanScope::All,
            ),
            node_id,
            execution_store: None,
            environment: None,

            registration_revoked: None,
            managed_desktop_admission: None,
            config,
            router: crate::AgentRouter::new(harnesses),
            lease: Arc::new(Mutex::new(None)),
            blocked_registration: Default::default(),
            local_auth: Arc::new(Mutex::new(None)),
            active: Arc::new(Mutex::new(HashMap::new())),
            cleanup_failure: Arc::new(Mutex::new(None)),
        }
    }

    /// The host supplies its journal for per-Session crash recovery.
    #[must_use]
    pub fn with_execution_store(
        mut self,
        store: Arc<talos_store::execution::WorkerExecutionStore>,
    ) -> Self {
        self.execution_store = Some(store);
        self
    }

    /// Selects the name reported in a refusal and the Sessions eligible for background scans.
    /// Call this before the host admits any session.
    #[must_use]
    pub fn with_session_policy(
        mut self,
        kind: talos_error::SessionOwnerKind,
        scan_scope: crate::SessionScanScope,
    ) -> Self {
        let root = self.session_owner.root().to_path_buf();
        self.session_owner = crate::SessionOwner::new(root, kind, scan_scope);
        self
    }

    pub fn session_owner(&self) -> crate::SessionOwner {
        self.session_owner.clone()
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
    pub fn with_router(mut self, router: crate::AgentRouter) -> Self {
        self.router = router;
        self
    }

    fn harness(&self, agent_id: &str) -> TalosResult<Arc<dyn AgentHarness>> {
        self.router.harness(agent_id)
    }

    async fn prepare_maintenance(
        &self,
        session: &agent_protocol::AgentSessionContext,
        peer: &str,
        expected: &talos_types::SessionHistoryCursor,
    ) -> TalosResult<(
        crate::SessionLease,
        session_gate::Reservation,
        Arc<dyn AgentHarness>,
    )> {
        let ownership = self.session_owner.pin(&session.session_id)?;
        let state = self.durable_state(session).await?;
        if state.active_turn.is_some() {
            return Err(TalosError::new(
                ErrorCode::ActiveTurnRunning,
                "Worker Session must be idle for maintenance.",
            ));
        }
        if state.history_cursor != *expected {
            return Err(TalosError::new(
                ErrorCode::EventCursorExpired,
                "Worker maintenance targets another causal history cursor.",
            ));
        }
        let reservation = self.session_gate.maintenance(session, peer, expected)?;
        let harness = self.harness(&session.agent_id)?;
        Ok((ownership, reservation, harness))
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

    async fn interrupt_typed(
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
            self.harness(&params.agent_id)?.interrupt(params).await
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
    pub fn with_managed_desktop_admission(mut self, admission: ManagedDesktopAdmission) -> Self {
        self.managed_desktop_admission = Some(admission);
        self
    }

    /// Hosts attach node-local authorization cancellation to the existing lease lifecycle.
    #[must_use]
    pub fn with_registration_revocation_hook(mut self, hook: Arc<dyn Fn() + Send + Sync>) -> Self {
        self.registration_revoked = Some(hook);
        self
    }

    pub fn clear_registration(&self) {
        if let Some(previous) = self.lease.lock().expect("Agent lease lock poisoned").take() {
            previous.revoked.cancel();
            if let Some(revoked) = &self.registration_revoked {
                revoked();
            }
        }
    }

    /// A protected host credential permits the host's already-authorized users.
    /// It is never advertised or sent through the cloud registration connection.
    pub fn install_local_auth(&self, auth: &NodeAuth) -> TalosResult<()> {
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

    pub fn clear_local_auth(&self) {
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
