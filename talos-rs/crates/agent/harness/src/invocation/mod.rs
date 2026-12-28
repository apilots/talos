use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use dashmap::mapref::entry::Entry;
use dashmap::DashMap;
use talos_agent_api::AgentTurnRef;
use talos_error::TalosError;
use talos_run_control::{ActiveRunControl, CancellationPolicy, RunControlScope, Settlement};
use tokio::sync::{watch, Notify, OnceCell};

mod context;
mod dream;
mod harness;
mod idle;
mod input;
mod maintenance;
mod port;
mod recording;
mod session_cache;
mod settlement;

use settlement::cleanup_task_count;

use talos_agent::{
    AgentCapabilities, AgentEventPipeline, AgentHarness, AgentHarnessServices, AgentProvider,
    AgentResult, AgentRunCheckpoint, AgentSessionContext, ExecutionEventJournal,
    SessionTurnInputSender,
};

pub(super) struct StoreEventJournal(pub(super) Arc<talos_store::SqliteExecutionStore>);

#[async_trait::async_trait]
impl ExecutionEventJournal for StoreEventJournal {
    async fn admit(
        &self,
        session: &AgentSessionContext,
        command: &agent_protocol::AgentExecutionCommand,
        events: Vec<talos_agent_api::AgentEvent>,
        checkpoint: &AgentRunCheckpoint,
    ) -> AgentResult<()> {
        self.0.admit(session, command, events, checkpoint).await
    }

    async fn append(
        &self,
        session: &AgentSessionContext,
        events: Vec<talos_agent_api::AgentEvent>,
        checkpoint: &AgentRunCheckpoint,
        settlement: Option<agent_protocol::AgentExecutionSettlement>,
    ) -> AgentResult<()> {
        self.0.append(session, events, checkpoint, settlement).await
    }
}

pub(super) fn event_journal(
    store: Arc<talos_store::SqliteExecutionStore>,
) -> Arc<dyn ExecutionEventJournal> {
    Arc::new(StoreEventJournal(store))
}

/// Compose one execution instance with its Provider, journal and host collaborators.
pub fn create_agent_harness<P: AgentProvider>(
    provider_kind: talos_types::AgentProviderKind,
    bound_agent_id: Option<&str>,
    provider: P,
    execution_store: Arc<talos_store::SqliteExecutionStore>,
    services: AgentHarnessServices,
) -> Arc<dyn AgentHarness> {
    let key = talos_agent::ProviderInstanceKey::for_session(provider_kind, bound_agent_id);
    Arc::new(
        DefaultAgentHarness::new(key, provider, execution_store)
            .with_provider_kind(provider_kind)
            .with_services(services),
    )
}

const RUN_COMPLETION_TIMEOUT: Duration = Duration::from_secs(5);
const RUN_CANCELLATION_POLICY: CancellationPolicy = CancellationPolicy {
    grace: Duration::from_secs(5),
};

#[derive(Clone)]
struct ActiveInvocation {
    identity: AgentTurnRef,
    invocation_id: u64,
    control: Arc<ActiveRunControl>,
    input: SessionTurnInputSender,
    pipeline: AgentEventPipeline,
    input_failure: watch::Sender<Option<TalosError>>,
}

#[derive(Clone)]
enum ActiveOperation {
    Reserved {
        identity: AgentTurnRef,
        invocation_id: u64,
        control: Arc<ActiveRunControl>,
    },
    Running(ActiveInvocation),
    CleanupPending {
        identity: AgentTurnRef,
        invocation_id: u64,
        control: Arc<ActiveRunControl>,
        task_count: u32,
    },
    Maintenance {
        operation_id: String,
        invocation_id: u64,
        control: Arc<ActiveRunControl>,
    },
    MaintenanceCleanupPending {
        invocation_id: u64,
        control: Arc<ActiveRunControl>,
    },
}

impl ActiveOperation {
    fn invocation_id(&self) -> u64 {
        match self {
            Self::Reserved { invocation_id, .. }
            | Self::CleanupPending { invocation_id, .. }
            | Self::Maintenance { invocation_id, .. }
            | Self::MaintenanceCleanupPending { invocation_id, .. } => *invocation_id,
            Self::Running(invocation) => invocation.invocation_id,
        }
    }
}

#[derive(Debug, Clone)]
enum IdleMaintenanceMode {
    Close,
    Clear,
    Retire,
}

#[derive(Debug, Clone)]
enum SessionOperationKind {
    Clear,
    Close,
    CancelWaiting(talos_agent_api::AgentContinuationRef),
}

struct SessionOperationOutcome {
    result: AgentResult<()>,
    settlement: Settlement,
}

struct CachedSession<S> {
    last_turn: tokio::time::Instant,
    context: AgentSessionContext,
    session: Arc<S>,
    control: Arc<ActiveRunControl>,
}

impl<S> Clone for CachedSession<S> {
    fn clone(&self) -> Self {
        Self {
            last_turn: self.last_turn,
            context: self.context.clone(),
            session: self.session.clone(),
            control: self.control.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct SessionCacheKey {
    pub(super) owner_user_id: String,
    pub(super) workspace_root: std::path::PathBuf,
    pub(super) session_id: String,
}

impl From<&AgentSessionContext> for SessionCacheKey {
    fn from(context: &AgentSessionContext) -> Self {
        Self {
            owner_user_id: context.workspace.user_id.clone(),
            workspace_root: context.workspace.root.clone(),
            session_id: context.session_id.clone(),
        }
    }
}

struct DefaultAgentHarnessInner<P: AgentProvider> {
    key: talos_agent::ProviderInstanceKey,
    provider_kind: Option<talos_types::AgentProviderKind>,
    capabilities: AgentCapabilities,
    provider: P,
    provider_control: Arc<ActiveRunControl>,
    provider_started: OnceCell<()>,
    idle_stop: tokio_util::sync::CancellationToken,
    execution_store: Arc<talos_store::SqliteExecutionStore>,
    accepting: AtomicBool,
    admission_gate: tokio::sync::Mutex<()>,
    shutdown_lock: tokio::sync::Mutex<()>,
    shutdown_done: AtomicBool,
    services: AgentHarnessServices,
    next_invocation_id: AtomicU64,
    active: DashMap<SessionCacheKey, ActiveOperation>,
    active_changed: Notify,
    sessions: DashMap<SessionCacheKey, CachedSession<P::Session>>,
}

/// Provider-neutral Harness host composed with one concrete Agent Provider.
///
/// This host owns admission, durable events and recovery, input delivery, and
/// exact Turn cancellation, sharing one lifecycle and canonical event reducer.
#[derive(Clone)]
pub(crate) struct DefaultAgentHarness<P: AgentProvider> {
    inner: Arc<DefaultAgentHarnessInner<P>>,
}

impl<P> DefaultAgentHarness<P>
where
    P: AgentProvider,
{
    /// Create one Harness host for an immutable runtime instance binding.
    pub(crate) fn new(
        key: talos_agent::ProviderInstanceKey,
        provider: P,
        execution_store: Arc<talos_store::SqliteExecutionStore>,
    ) -> Self {
        let capabilities = provider.capabilities().clone();
        Self {
            inner: Arc::new(DefaultAgentHarnessInner {
                key,
                provider_kind: None,
                capabilities,
                provider,
                provider_control: Arc::new(ActiveRunControl::new(
                    RunControlScope::ProcessOperation {
                        operation_id: format!("provider_{}", uuid::Uuid::new_v4().simple()),
                    },
                )),
                provider_started: OnceCell::new(),
                idle_stop: Default::default(),
                execution_store,
                accepting: AtomicBool::new(true),
                admission_gate: tokio::sync::Mutex::new(()),
                shutdown_lock: tokio::sync::Mutex::new(()),
                shutdown_done: AtomicBool::new(false),
                services: Default::default(),
                next_invocation_id: AtomicU64::new(1),
                active: DashMap::new(),
                active_changed: Notify::new(),
                sessions: DashMap::new(),
            }),
        }
    }

    #[cfg(test)]
    pub(crate) fn cached_session_count(&self) -> usize {
        self.inner.sessions.len()
    }

    #[cfg(test)]
    pub(crate) async fn cache_session_for_test(
        &self,
        context: AgentSessionContext,
    ) -> AgentResult<()> {
        self.session(context, &self.inner.provider_control, None)
            .await
            .map(|_| ())
    }

    pub(crate) fn with_provider_kind(
        mut self,
        provider_kind: talos_types::AgentProviderKind,
    ) -> Self {
        Arc::get_mut(&mut self.inner)
            .expect("Harness is not shared during assembly")
            .provider_kind = Some(provider_kind);
        self
    }

    pub(crate) fn with_services(mut self, services: AgentHarnessServices) -> Self {
        Arc::get_mut(&mut self.inner)
            .expect("Harness is not shared during assembly")
            .services = services;
        self
    }

    fn validate_session_binding(
        &self,
        provider_kind: talos_types::AgentProviderKind,
        bound_agent_id: Option<&str>,
    ) -> AgentResult<()> {
        let requested =
            talos_agent::ProviderInstanceKey::for_session(provider_kind, bound_agent_id);
        if requested == self.inner.key {
            return Ok(());
        }
        Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "AgentContext is bound to another Agent Harness",
        ))
    }

    fn validate_session_context(&self, session: &AgentSessionContext) -> AgentResult<()> {
        self.validate_session_binding(session.provider_kind, session.bound_agent_id.as_deref())
    }

    fn allocate_invocation_id(&self) -> u64 {
        self.inner
            .next_invocation_id
            .fetch_add(1, Ordering::Relaxed)
    }

    fn reserve(
        &self,
        key: &SessionCacheKey,
        identity: &AgentTurnRef,
        control: Arc<ActiveRunControl>,
    ) -> AgentResult<u64> {
        if !self.inner.accepting.load(Ordering::Acquire) {
            return Err(TalosError::new(
                talos_error::ErrorCode::InternalError,
                "Agent Harness is shutting down",
            ));
        }
        let invocation_id = self.allocate_invocation_id();
        match self.inner.active.entry(key.clone()) {
            Entry::Occupied(entry) => {
                if matches!(
                    entry.get(),
                    ActiveOperation::CleanupPending { .. }
                        | ActiveOperation::MaintenanceCleanupPending { .. }
                ) {
                    Err(TalosError::new(
                        talos_error::ErrorCode::RunCleanupUnconfirmed,
                        format!(
                            "session `{}` has unconfirmed Agent cleanup",
                            identity.session_id
                        ),
                    ))
                } else {
                    Err(TalosError::new(
                        talos_error::ErrorCode::InternalError,
                        format!(
                            "session `{}` unexpectedly has an active Agent operation without SessionGate exclusion",
                            identity.session_id
                        ),
                    ))
                }
            }
            Entry::Vacant(entry) => {
                entry.insert(ActiveOperation::Reserved {
                    identity: identity.clone(),
                    invocation_id,
                    control: control.clone(),
                });
                if !self.inner.accepting.load(Ordering::Acquire)
                    && self
                        .inner
                        .active
                        .remove_if(key, |_, active| {
                            matches!(
                                active,
                                ActiveOperation::Reserved {
                                    identity: active_identity,
                                    invocation_id: active_id,
                                    control: active_control,
                                } if active_identity == identity
                                    && *active_id == invocation_id
                                    && Arc::ptr_eq(active_control, &control)
                            )
                        })
                        .is_some()
                {
                    self.inner.active_changed.notify_waiters();
                    return Err(TalosError::new(
                        talos_error::ErrorCode::InternalError,
                        "Agent Harness is shutting down",
                    ));
                }
                Ok(invocation_id)
            }
        }
    }

    fn activate(&self, key: &SessionCacheKey, invocation: ActiveInvocation) -> AgentResult<()> {
        match self.inner.active.entry(key.clone()) {
            Entry::Occupied(mut entry) => match entry.get() {
                ActiveOperation::Reserved {
                    identity,
                    invocation_id,
                    ..
                } if identity == &invocation.identity
                    && *invocation_id == invocation.invocation_id =>
                {
                    entry.insert(ActiveOperation::Running(invocation));
                    Ok(())
                }
                _ => Err(TalosError::new(
                    talos_error::ErrorCode::Conflict,
                    "Agent run reservation changed before Provider start",
                )),
            },
            Entry::Vacant(_) => Err(TalosError::new(
                talos_error::ErrorCode::ResourceNotFound,
                "Agent run reservation disappeared before Provider start",
            )),
        }
    }

    fn remove_exact(&self, key: &SessionCacheKey, identity: &AgentTurnRef, invocation_id: u64) {
        if self
            .inner
            .active
            .remove_if(key, |_, active| {
                let matches = match active {
                    ActiveOperation::Reserved {
                        identity: current,
                        invocation_id: current_id,
                        ..
                    } => current == identity && *current_id == invocation_id,
                    ActiveOperation::Running(invocation) => {
                        invocation.identity == *identity
                            && invocation.invocation_id == invocation_id
                    }
                    ActiveOperation::CleanupPending { .. }
                    | ActiveOperation::Maintenance { .. }
                    | ActiveOperation::MaintenanceCleanupPending { .. } => false,
                };
                if matches {
                    if let Some(mut cached) = self.inner.sessions.get_mut(key) {
                        cached.last_turn = tokio::time::Instant::now();
                    }
                }
                matches
            })
            .is_some()
        {
            self.inner.active_changed.notify_waiters();
        }
    }

    fn mark_cleanup_pending(
        &self,
        key: &SessionCacheKey,
        identity: &AgentTurnRef,
        invocation_id: u64,
        control: Arc<ActiveRunControl>,
        settlement: &talos_run_control::Settlement,
    ) {
        if let Entry::Occupied(mut entry) = self.inner.active.entry(key.clone()) {
            let matches_current = match entry.get() {
                ActiveOperation::Reserved {
                    identity: current,
                    invocation_id: current_id,
                    ..
                } => current == identity && *current_id == invocation_id,
                ActiveOperation::Running(invocation) => {
                    invocation.identity == *identity && invocation.invocation_id == invocation_id
                }
                ActiveOperation::CleanupPending { .. }
                | ActiveOperation::Maintenance { .. }
                | ActiveOperation::MaintenanceCleanupPending { .. } => false,
            };
            if matches_current {
                entry.insert(ActiveOperation::CleanupPending {
                    identity: identity.clone(),
                    invocation_id,
                    control,
                    task_count: cleanup_task_count(settlement),
                });
                self.inner.active_changed.notify_waiters();
            }
        }
    }
}

#[cfg(test)]
impl DefaultAgentHarness<crate::test_support::harness::FakeProvider> {
    /// Exercise the direct Harness path, including cases that never enter a Provider.
    pub(super) async fn begin_turn(
        &self,
        identity: AgentTurnRef,
    ) -> (
        talos_agent::AgentProgressEventReceiver,
        talos_agent::AgentRunSettlementReceiver,
    ) {
        let run = self
            .start(crate::test_support::turn::run_params(identity, "message-1"))
            .await
            .expect("admit run");
        crate::test_support::turn::commit(run).await
    }
}

#[cfg(test)]
mod test_support {
    pub(super) use crate::test_support::harness::*;
    pub(super) use crate::test_support::turn::*;

    pub(super) async fn execution_store() -> (
        tempfile::TempDir,
        std::sync::Arc<talos_store::SqliteExecutionStore>,
    ) {
        let directory = tempfile::tempdir().unwrap();
        let store = open_journal(directory.path()).await;
        (directory, store)
    }

    pub(super) async fn harness_fixture(
        provider: FakeProvider,
    ) -> (tempfile::TempDir, super::DefaultAgentHarness<FakeProvider>) {
        let (directory, journal) = execution_store().await;
        let harness = super::DefaultAgentHarness::new(
            talos_agent::ProviderInstanceKey::Agent(TEST_AGENT_ID.into()),
            provider,
            journal,
        );
        (directory, harness)
    }
}

#[cfg(test)]
#[path = "harness_execution_tests.rs"]
mod execution_tests;
#[cfg(test)]
#[path = "harness_management_tests.rs"]
mod management_tests;

#[cfg(test)]
#[path = "harness_recording_tests.rs"]
mod recording_tests;

#[cfg(test)]
#[path = "harness_dream_tests.rs"]
mod dream_tests;
