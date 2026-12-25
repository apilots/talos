use std::collections::HashSet;
use std::sync::{Arc, RwLock};

use super::BoundSession;
#[cfg(any(test, feature = "test-support"))]
use crate::turns::session_gate::RunAdmission;
use crate::turns::session_gate::SessionGate;
use agent_protocol::{AgentContext, AgentHarness, AgentSessionContext, NodeEnvironment};
use talos_agent::ProviderInstanceKey;
#[cfg(any(test, feature = "test-support"))]
use talos_agent_api::AgentTurnRef;
use talos_config::Config;
use talos_error::{ErrorCode, TalosError, TalosResult};
use tokio_util::sync::CancellationToken;

use super::{ExecutionCapabilities, ExecutionMode, JournalCapabilities, LocalResourceBinder};

pub(crate) use super::recovery::durable_state_with;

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

/// Focused execution core holding only execution resources, `SessionGate`,
/// `SessionOwner`, coordinator `peer_id`, and lifecycle cancellation.
#[derive(Clone)]
pub(crate) struct ExecutionCore {
    pub(crate) session_gate: SessionGate,
    pub(crate) session_owner: Arc<RwLock<Option<talos_run_control::SessionOwner>>>,
    pub(crate) peer_id: Arc<RwLock<Option<String>>>,
    pub(crate) execution_store: Option<Arc<talos_store::SqliteExecutionStore>>,
    pub(crate) harnesses: Option<crate::agents::InstanceHarnesses>,
    pub(crate) management_targets: Option<Arc<HashSet<ProviderInstanceKey>>>,
    pub(crate) config: Option<Arc<RwLock<Config>>>,
    pub(crate) worktrees: Option<Arc<crate::workspace::WorktreeService>>,
    pub(crate) resource_binder: Option<LocalResourceBinder>,
    pub(crate) environment: Option<Arc<dyn NodeEnvironment>>,
    pub(crate) llm_provider_router: Option<Arc<dyn talos_llm_provider::LlmProviderRouter>>,
    pub(crate) title_locks: Arc<agent_protocol::KeyedLocks>,
    pub(super) stopped: CancellationToken,
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) test_faults: Option<Arc<crate::test_support::runtime::TestExecutionFaults>>,
}

impl ExecutionCore {
    pub(crate) fn from_capabilities(
        capabilities: ExecutionCapabilities,
    ) -> (Self, crate::turns::queue::SessionMessageQueueService) {
        let queue_limit = capabilities.config().map_or(10, |cfg| {
            cfg.read()
                .expect("Execution config lock")
                .agent
                .message_queue
                .max_messages_per_session
        });
        let session_gate = capabilities.session_gate();
        #[cfg(any(test, feature = "test-support"))]
        let message_queue = capabilities
            .test_fixture()
            .and_then(|fixture| fixture.message_queue.clone())
            .unwrap_or_else(|| {
                crate::turns::queue::SessionMessageQueueService::new(queue_limit)
                    .expect("validated queue capacity")
            });
        #[cfg(not(any(test, feature = "test-support")))]
        let message_queue = crate::turns::queue::SessionMessageQueueService::new(queue_limit)
            .expect("validated queue capacity");
        let mut core = Self {
            session_gate,
            session_owner: Arc::new(RwLock::new(None)),
            peer_id: Arc::new(RwLock::new(None)),
            execution_store: None,
            harnesses: None,
            management_targets: None,
            config: None,
            worktrees: None,
            resource_binder: None,
            environment: None,
            llm_provider_router: None,
            title_locks: Arc::new(agent_protocol::KeyedLocks::default()),
            stopped: CancellationToken::new(),
            #[cfg(any(test, feature = "test-support"))]
            test_faults: None,
        };
        let apply_journal = |core: &mut Self, j: JournalCapabilities| {
            core.session_owner = Arc::new(RwLock::new(Some(j.session_owner)));
            core.peer_id = Arc::new(RwLock::new(Some(j.peer_id)));
            core.execution_store = Some(j.execution_store);
            core.config = Some(j.config);
            core.worktrees = Some(j.worktrees);
            core.environment = Some(j.environment);
        };
        match capabilities.mode {
            ExecutionMode::Bare => {}
            ExecutionMode::Management { environment } => core.environment = Some(environment),
            ExecutionMode::ManagementJournal {
                journal,
                management_targets,
            } => {
                apply_journal(&mut core, journal);
                core.management_targets = Some(management_targets);
            }
            ExecutionMode::Live {
                journal,
                harnesses,
                resource_binder,
                llm_provider_router,
                stopped,
                ..
            } => {
                apply_journal(&mut core, journal);
                core.harnesses = Some(harnesses);
                core.resource_binder = Some(resource_binder);
                core.llm_provider_router = Some(llm_provider_router);
                core.stopped = stopped;
            }
            #[cfg(any(test, feature = "test-support"))]
            ExecutionMode::TestFixture(fixture) => {
                core.session_owner = Arc::new(RwLock::new(fixture.session_owner));
                core.peer_id = Arc::new(RwLock::new(fixture.peer_id));
                core.execution_store = fixture.execution_store;
                core.harnesses = fixture.harnesses;
                core.management_targets = fixture.management_targets;
                core.config = fixture.config;
                core.worktrees = fixture.worktrees;
                core.environment = fixture.environment;
                core.llm_provider_router = fixture.llm_provider_router;
                core.test_faults = fixture.test_faults;
            }
        }
        (core, message_queue)
    }

    pub(crate) fn set_session_owner(&self, owner: talos_run_control::SessionOwner) {
        *self.session_owner.write().expect("session owner lock") = Some(owner);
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

    pub(crate) fn is_management_only(&self) -> bool {
        self.management_targets.is_some()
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
        self.resource_binder.clone().unwrap_or_else(|| {
            if self.is_management_only() {
                Arc::new(|_| Box::pin(async { Err(TalosError::authorization_denied()) }))
            } else {
                Arc::new(|_| Box::pin(async { Ok(Box::new(()) as Box<dyn Send>) }))
            }
        })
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
