//! One host owns admission, Session fencing and reconciliation for every entry point.
use std::collections::HashSet;
use std::future::Future;
use std::sync::{Arc, Mutex};
#[cfg(test)]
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
#[path = "state.rs"]
mod state;

use crate::turn::session_gate;

pub type ResourceGuardFuture = agent_protocol::AgentFuture<'static, TalosResult<Box<dyn Send>>>;
pub(crate) type QueueResourceBinder =
    Arc<dyn Fn(&agent_protocol::AgentSessionContext, &str) -> ResourceGuardFuture + Send + Sync>;
pub type LocalResourceBinder =
    Arc<dyn Fn(&agent_protocol::AgentSessionContext) -> ResourceGuardFuture + Send + Sync>;
#[cfg(test)]
pub(crate) type BeforeGateReleaseHook = Arc<
    dyn Fn(&talos_types::AgentTurnRef) -> agent_protocol::AgentFuture<'static, ()> + Send + Sync,
>;
type TurnKey = (talos_agent::ProviderInstanceKey, String, String);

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
    pub(crate) management_targets:
        Option<Arc<std::collections::HashSet<talos_agent::ProviderInstanceKey>>>,
    pub(crate) automation_mutations: Arc<tokio::sync::RwLock<()>>,
    pub(crate) automation:
        Arc<std::sync::OnceLock<crate::agent::automation::SessionAutomationService>>,
    #[cfg(any(test, feature = "test-support"))]
    queue_delivery: Option<Arc<dyn Fn(bool) -> TalosResult<()> + Send + Sync>>,
    #[cfg(test)]
    before_gate_release: Option<BeforeGateReleaseHook>,
    pub(crate) message_queue: crate::agent::message_queue::SessionMessageQueueService,
    pub(crate) send_gates: Arc<agent_protocol::KeyedLocks>,
    pub(crate) queue_dispatch: crate::agent::message_queue::Dispatches,
    node_id: String,
    session_gate: session_gate::SessionGate,
    pub(crate) execution_store: Option<Arc<talos_store::SqliteExecutionStore>>,
    pub(crate) environment: Option<Arc<dyn agent_protocol::NodeEnvironment>>,
    config: Arc<std::sync::RwLock<Config>>,
    worktrees: Option<Arc<crate::workspace::WorktreeService>>,
    harnesses: crate::agent::InstanceHarnesses,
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

    pub(crate) fn check_management_target(
        &self,
        key: &talos_agent::ProviderInstanceKey,
    ) -> TalosResult<()> {
        if self
            .management_targets
            .as_ref()
            .is_some_and(|targets| targets.contains(key))
        {
            return Ok(());
        }
        self.harness(key).map(drop)
    }

    pub(crate) fn authorize_queue(
        &self,
        session: &agent_protocol::AgentSessionContext,
    ) -> TalosResult<()> {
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

    // Restore only our own candidate. A concurrent replacement must win.
    pub(crate) fn restore_queue_binding(
        &self,
        rejected: &Arc<BoundSession>,
        previous: &Arc<BoundSession>,
    ) {
        self.session_gate.restore_binding(rejected, previous);
    }

    pub(crate) fn check_session_binding(
        &self,
        session: &agent_protocol::AgentSessionContext,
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
        self.check_management_target(&session_instance_key(&context.session))?;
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

    pub fn with_provider_harnesses(
        node_id: String,
        config: Arc<std::sync::RwLock<Config>>,
        harnesses: Vec<(
            talos_types::AgentProviderKind,
            Option<String>,
            Arc<dyn AgentHarness>,
        )>,
    ) -> Self {
        let entries = harnesses
            .into_iter()
            .map(|(provider_kind, bound_agent_id, harness)| {
                (
                    talos_agent::ProviderInstanceKey::for_session(
                        provider_kind,
                        bound_agent_id.as_deref(),
                    ),
                    harness,
                )
            })
            .collect();
        Self::new(node_id, config, entries)
    }

    pub(crate) fn new(
        node_id: String,
        config: Arc<std::sync::RwLock<Config>>,
        harnesses: Vec<(talos_agent::ProviderInstanceKey, Arc<dyn AgentHarness>)>,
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
            #[cfg(test)]
            before_gate_release: None,
            management_targets: None,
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
            harnesses: crate::agent::InstanceHarnesses::new(harnesses),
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
    pub fn test_automation_engine(
        self,
        queue: crate::agent::message_queue::SessionMessageQueueService,
        store: Arc<talos_store::SqliteExecutionStore>,
        delivery: Arc<dyn Fn(bool) -> TalosResult<()> + Send + Sync>,
    ) -> TalosResult<(
        Self,
        String,
        crate::agent::automation::test_support::AutomationHarness,
    )> {
        let mut engine = self.with_execution_store(store);
        engine.message_queue = queue;
        engine.queue_delivery = Some(delivery);
        let peer = uuid::Uuid::new_v4().to_string();
        let automation = crate::agent::automation::test_support::AutomationHarness::new(
            engine.clone(),
            peer.clone(),
        );
        Ok((engine, peer, automation))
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

    #[doc(hidden)]
    pub fn session_gate(&self) -> session_gate::SessionGate {
        self.session_gate.clone()
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_session_gate(mut self, gate: session_gate::SessionGate) -> Self {
        self.session_gate = gate;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_before_gate_release(mut self, hook: BeforeGateReleaseHook) -> Self {
        self.before_gate_release = Some(hook);
        self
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
        harnesses: crate::agent::InstanceHarnesses,
        worktrees: Arc<crate::workspace::WorktreeService>,
    ) -> Self {
        self.worktrees = Some(worktrees);
        self.harnesses = harnesses;
        self
    }

    pub(crate) fn harness(
        &self,
        key: &talos_agent::ProviderInstanceKey,
    ) -> TalosResult<Arc<dyn AgentHarness>> {
        self.harnesses.harness(key)
    }

    fn prepare_interrupt(
        &self,
        params: &AgentInterruptParams,
        peer: &str,
    ) -> TalosResult<Option<ActiveInterrupt>> {
        self.ensure_active()?;
        let key = talos_agent::ProviderInstanceKey::for_session(
            params.provider_kind,
            params.bound_agent_id.as_deref(),
        );
        let local = self
            .active
            .lock()
            .expect("Agent active lock poisoned")
            .contains(&(
                key.clone(),
                params.identity.session_id.clone(),
                params.identity.turn_id.clone(),
            ));
        if local {
            let cleanup_confirmed = self.session_gate.authorize_active(
                params.provider_kind,
                params.bound_agent_id.as_deref(),
                &params.identity,
                peer,
            )?;
            Ok(Some(ActiveInterrupt {
                harness: self.harness(&key)?,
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
                params.provider_kind,
                params.bound_agent_id.as_deref(),
                &params.identity,
                peer,
                || !self.session_owner.holds_turn(&params.identity),
            )?;
            // The local journal owns waiting/restarted execution settlement.
            let key = talos_agent::ProviderInstanceKey::for_session(
                params.provider_kind,
                params.bound_agent_id.as_deref(),
            );
            let identity = params.identity.clone();
            let outcome = self.harness(&key)?.interrupt(params).await?;
            if outcome == talos_agent_api::AgentInterruptOutcome::Cancelled {
                self.session_owner.release_turn(&identity);
            }
            Ok(outcome)
        }
    }

    #[cfg(test)]
    async fn shutdown_harness(
        &self,
        key: &talos_agent::ProviderInstanceKey,
        harness: Arc<dyn AgentHarness>,
        timeout: Duration,
    ) -> TalosResult<()> {
        let result = harness.shutdown(timeout).await;
        if result.is_ok() {
            self.harnesses.remove_if_same(key, &harness);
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
                self.harness(&session_instance_key(&session))?
                    .read_session_execution_state(session)
                    .await
            }
        }
    }
}
pub(crate) fn session_instance_key(
    session: &agent_protocol::AgentSessionContext,
) -> talos_agent::ProviderInstanceKey {
    talos_agent::ProviderInstanceKey::for_session(
        session.provider_kind,
        session.bound_agent_id.as_deref(),
    )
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
    provider_kind: talos_types::AgentProviderKind,
    bound_agent_id: Option<&str>,
    identity: &talos_agent_api::AgentTurnRef,
) -> TalosResult<()> {
    match harness
        .interrupt(AgentInterruptParams {
            provider_kind,
            bound_agent_id: bound_agent_id.map(str::to_owned),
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
