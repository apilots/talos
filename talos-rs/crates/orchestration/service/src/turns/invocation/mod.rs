use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use dashmap::mapref::entry::Entry;
use dashmap::DashMap;
use talos_agent_api::AgentTurnRef;
use talos_error::TalosError;
use talos_run_control::{ActiveRunControl, CancellationPolicy, RunControlScope, Settlement};
use tokio::sync::{watch, Notify, OnceCell};

#[cfg(test)]
mod acp_tests;
mod context;
mod dream;
mod harness;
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
pub(crate) fn create_agent_harness<P: AgentProvider>(
    provider_kind: talos_types::AgentProviderKind,
    bound_agent_id: Option<&str>,
    provider: P,
    execution_store: Arc<talos_store::SqliteExecutionStore>,
    services: AgentHarnessServices,
) -> Arc<dyn AgentHarness> {
    let key = talos_agent::ProviderInstanceKey::for_session(provider_kind, bound_agent_id);
    Arc::new(DefaultAgentHarness::new(key, provider, execution_store).with_services(services))
}

const RUN_COMPLETION_TIMEOUT: Duration = Duration::from_secs(5);
const RUN_CANCELLATION_POLICY: CancellationPolicy = CancellationPolicy {
    grace: Duration::from_secs(5),
};

#[derive(Clone)]
struct ActiveInvocation {
    identity: AgentTurnRef,
    control: Arc<ActiveRunControl>,
    input: SessionTurnInputSender,
    pipeline: AgentEventPipeline,
    input_failure: watch::Sender<Option<TalosError>>,
}

#[derive(Clone)]
enum ActiveOperation {
    Reserved {
        identity: AgentTurnRef,
        control: Arc<ActiveRunControl>,
    },
    Running(ActiveInvocation),
    CleanupPending {
        identity: AgentTurnRef,
        control: Arc<ActiveRunControl>,
        task_count: u32,
    },
    Maintenance {
        operation_id: String,
        control: Arc<ActiveRunControl>,
    },
    MaintenanceCleanupPending {
        control: Arc<ActiveRunControl>,
    },
}

#[derive(Debug, Clone)]
enum IdleMaintenanceMode {
    Clear,
    Retire,
    Close,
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
    context: AgentSessionContext,
    session: Arc<S>,
    control: Arc<ActiveRunControl>,
}

impl<S> Clone for CachedSession<S> {
    fn clone(&self) -> Self {
        Self {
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
    capabilities: AgentCapabilities,
    provider: P,
    provider_control: Arc<ActiveRunControl>,
    provider_started: OnceCell<()>,
    execution_store: Arc<talos_store::SqliteExecutionStore>,
    accepting: AtomicBool,
    admission_gate: tokio::sync::Mutex<()>,
    shutdown_lock: tokio::sync::Mutex<()>,
    shutdown_done: AtomicBool,
    services: AgentHarnessServices,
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
                capabilities,
                provider,
                provider_control: Arc::new(ActiveRunControl::new(
                    RunControlScope::ProcessOperation {
                        operation_id: format!("provider_{}", uuid::Uuid::new_v4().simple()),
                    },
                )),
                provider_started: OnceCell::new(),
                execution_store,
                accepting: AtomicBool::new(true),
                admission_gate: tokio::sync::Mutex::new(()),
                shutdown_lock: tokio::sync::Mutex::new(()),
                shutdown_done: AtomicBool::new(false),
                services: Default::default(),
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
        self.session(context, &self.inner.provider_control)
            .await
            .map(|_| ())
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

    fn reserve(
        &self,
        key: &SessionCacheKey,
        identity: &AgentTurnRef,
        control: Arc<ActiveRunControl>,
    ) -> AgentResult<()> {
        if !self.inner.accepting.load(Ordering::Acquire) {
            return Err(TalosError::new(
                talos_error::ErrorCode::InternalError,
                "Agent Harness is shutting down",
            ));
        }
        match self.inner.active.entry(key.clone()) {
            Entry::Occupied(_) => Err(TalosError::new(
                talos_error::ErrorCode::ActiveTurnRunning,
                format!(
                    "session `{}` already has an active Agent operation",
                    identity.session_id
                ),
            )),
            Entry::Vacant(entry) => {
                entry.insert(ActiveOperation::Reserved {
                    identity: identity.clone(),
                    control: control.clone(),
                });
                if !self.inner.accepting.load(Ordering::Acquire)
                    && self.inner.active.get(key).is_some_and(|active| {
                        matches!(
                            active.value(),
                            ActiveOperation::Reserved {
                                identity: active_identity,
                                control: active_control,
                            } if active_identity == identity && Arc::ptr_eq(active_control, &control)
                        )
                    })
                {
                    self.inner.active.remove(key);
                    self.inner.active_changed.notify_waiters();
                    return Err(TalosError::new(
                        talos_error::ErrorCode::InternalError,
                        "Agent Harness is shutting down",
                    ));
                }
                Ok(())
            }
        }
    }

    fn activate(&self, key: &SessionCacheKey, invocation: ActiveInvocation) -> AgentResult<()> {
        match self.inner.active.entry(key.clone()) {
            Entry::Occupied(mut entry) => match entry.get() {
                ActiveOperation::Reserved { identity, .. } if identity == &invocation.identity => {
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

    fn remove_exact(&self, key: &SessionCacheKey, identity: &AgentTurnRef) {
        if self
            .inner
            .active
            .remove_if(key, |_, active| match active {
                ActiveOperation::Reserved {
                    identity: current, ..
                } => current == identity,
                ActiveOperation::Running(invocation) => invocation.identity == *identity,
                ActiveOperation::CleanupPending { .. }
                | ActiveOperation::Maintenance { .. }
                | ActiveOperation::MaintenanceCleanupPending { .. } => false,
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
        control: Arc<ActiveRunControl>,
        settlement: &talos_run_control::Settlement,
    ) {
        if let Entry::Occupied(mut entry) = self.inner.active.entry(key.clone()) {
            entry.insert(ActiveOperation::CleanupPending {
                identity: identity.clone(),
                control,
                task_count: cleanup_task_count(settlement),
            });
            self.inner.active_changed.notify_waiters();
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
