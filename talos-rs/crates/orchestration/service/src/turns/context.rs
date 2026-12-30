use std::collections::HashSet;
use std::sync::{Arc, OnceLock, RwLock, Weak};

use agent_protocol::{AgentCommandIdentity, AgentRunIntent};
use sha2::{Digest, Sha256};
use talos_agent::ProviderInstanceKey;
use talos_agent_api::AgentUserInput;
use talos_error::{ErrorCode, TalosError, TalosResult};
use tokio_util::sync::{CancellationToken, DropGuard};

use super::session_gate::SessionGate;
use super::{ExecutionCore, LocalResourceBinder, TurnService};

/// Transport identities proposed to the execution runtime.
pub(crate) struct PreparedTurnSubmission {
    pub request_id: String,
    pub turn_id: String,
    pub message_id: String,
    pub command: Option<AgentCommandIdentity>,
}

#[derive(Debug, Clone)]
pub(crate) struct TurnRetryParams {
    pub input: AgentUserInput,
    pub client_message_id: String,
    pub retry_of_message_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettingsRefreshOutcome {
    Refreshed,
    Unsupported,
}

/// Single-use attachment for scoped in-process tool and subagent calls.
#[derive(Clone, Default)]
pub struct ExecutionAttachment {
    pub(super) local: Arc<RwLock<Option<super::resources::LocalResolver>>>,
    inner: Arc<ExecutionAttachmentInner>,
}

struct ExecutionAttachmentInner {
    lifetime: OnceLock<Weak<DropGuard>>,
    stopped: CancellationToken,
    resources: talos_harness::resources::InvocationResources,
    scheduler: Arc<crate::automation::SessionScheduler>,
    services: OnceLock<AttachedServices>,
}

impl Default for ExecutionAttachmentInner {
    fn default() -> Self {
        let stopped = CancellationToken::new();
        Self {
            lifetime: OnceLock::new(),
            scheduler: Arc::new(crate::automation::SessionScheduler::new(
                stopped.child_token(),
            )),
            stopped,
            resources: Default::default(),
            services: OnceLock::new(),
        }
    }
}

struct AttachedServices {
    turns: Weak<TurnService>,
    automation: Weak<crate::automation::SessionAutomationService>,
}

impl ExecutionAttachment {
    pub fn attach_host(&self) -> TalosResult<Arc<DropGuard>> {
        // Create only one guard: dropping a rejected second guard would stop the live host.
        let mut installed = None;
        self.inner.lifetime.get_or_init(|| {
            let guard = Arc::new(self.inner.stopped.clone().drop_guard());
            let weak = Arc::downgrade(&guard);
            installed = Some(guard);
            weak
        });
        installed.ok_or_else(|| {
            TalosError::new(ErrorCode::Conflict, "Execution host is already installed.")
        })
    }

    pub fn stop_token(&self) -> CancellationToken {
        self.inner.stopped.clone()
    }

    pub(super) fn resources(&self) -> &talos_harness::resources::InvocationResources {
        &self.inner.resources
    }

    pub fn has_automation_scheduler(&self) -> bool {
        self.inner.scheduler.is_running()
    }

    pub async fn stop_automation(&self) -> TalosResult<()> {
        self.inner.scheduler.stop().await
    }

    pub async fn shutdown(&self) -> TalosResult<()> {
        self.inner.stopped.cancel();
        self.stop_automation().await
    }

    pub(crate) fn attach_services(
        &self,
        lifetime: &Arc<DropGuard>,
        turns: &Arc<TurnService>,
        automation: &Arc<crate::automation::SessionAutomationService>,
    ) -> TalosResult<()> {
        if !Arc::ptr_eq(&self.active_host()?, lifetime) {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Execution attachment belongs to another host.",
            ));
        }
        self.publish(AttachedServices {
            turns: Arc::downgrade(turns),
            automation: Arc::downgrade(automation),
        })
    }

    #[cfg(test)]
    pub(in crate::turns) fn attach_turns(&self, turns: &Arc<TurnService>) -> TalosResult<()> {
        self.publish(AttachedServices {
            turns: Arc::downgrade(turns),
            automation: Weak::new(),
        })
    }

    fn publish(&self, services: AttachedServices) -> TalosResult<()> {
        self.inner.services.set(services).map_err(|_| {
            TalosError::new(ErrorCode::Conflict, "Execution entry is already attached.")
        })
    }

    pub(crate) fn is_host_bound(&self) -> bool {
        self.inner.lifetime.get().is_some()
    }

    pub(crate) fn ensure_host_active(&self) -> TalosResult<()> {
        if self.inner.stopped.is_cancelled() {
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Execution entry has stopped.",
            ));
        }
        Ok(())
    }

    fn active_host(&self) -> TalosResult<Arc<DropGuard>> {
        self.inner
            .lifetime
            .get()
            .and_then(Weak::upgrade)
            .filter(|_| !self.inner.stopped.is_cancelled())
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::ServiceUnavailable,
                    "Execution entry has stopped.",
                )
            })
    }

    pub(in crate::turns) fn active_execution(
        &self,
    ) -> TalosResult<(Arc<DropGuard>, Arc<TurnService>)> {
        let host = self.active_host()?;
        let turns = self
            .inner
            .services
            .get()
            .and_then(|services| services.turns.upgrade())
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::ServiceUnavailable,
                    "Execution entry is unavailable.",
                )
            })?;
        Ok((host, turns))
    }

    pub(crate) fn session_automation(
        &self,
    ) -> TalosResult<Arc<crate::automation::SessionAutomationService>> {
        let _host = self.active_host()?;
        self.inner
            .services
            .get()
            .and_then(|services| services.automation.upgrade())
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::ServiceUnavailable,
                    "Session automation is unavailable.",
                )
            })
    }
}

#[derive(Clone)]
pub struct JournalCapabilities {
    pub execution_store: Arc<talos_store::SqliteExecutionStore>,
    pub config: Arc<RwLock<talos_config::Config>>,
    pub worktrees: Arc<crate::workspace::WorktreeService>,
    pub session_gate: SessionGate,
    pub session_owner: talos_run_control::SessionOwner,
    pub environment: Arc<dyn agent_protocol::NodeEnvironment>,
    pub peer_id: String,
}

#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Default)]
pub(crate) struct TestExecutionCapabilities {
    pub(crate) execution_store: Option<Arc<talos_store::SqliteExecutionStore>>,
    pub(crate) harnesses: Option<crate::agents::InstanceHarnesses>,
    pub(crate) management_targets: Option<Arc<HashSet<ProviderInstanceKey>>>,
    pub(crate) config: Option<Arc<RwLock<talos_config::Config>>>,
    pub(crate) worktrees: Option<Arc<crate::workspace::WorktreeService>>,
    pub(crate) session_gate: Option<SessionGate>,
    pub(crate) session_owner: Option<talos_run_control::SessionOwner>,
    pub(crate) environment: Option<Arc<dyn agent_protocol::NodeEnvironment>>,
    pub(crate) peer_id: Option<String>,
    pub(crate) llm_provider_router: Option<Arc<dyn talos_llm_provider::LlmProviderRouter>>,
    pub(crate) message_queue: Option<crate::turns::queue::SessionMessageQueueService>,
    pub(crate) test_faults: Option<Arc<crate::test_support::runtime::TestExecutionFaults>>,
}

#[derive(Clone)]
pub(crate) enum ExecutionMode {
    Bare,
    Management {
        environment: Arc<dyn agent_protocol::NodeEnvironment>,
    },
    ManagementJournal {
        journal: JournalCapabilities,
        management_targets: Arc<HashSet<ProviderInstanceKey>>,
    },
    Live {
        journal: JournalCapabilities,
        harnesses: crate::agents::InstanceHarnesses,
        resource_binder: LocalResourceBinder,
        llm_provider_router: Arc<dyn talos_llm_provider::LlmProviderRouter>,
        lifetime: Arc<DropGuard>,
        host_attachment: ExecutionAttachment,
    },
    #[cfg(any(test, feature = "test-support"))]
    TestFixture(Box<TestExecutionCapabilities>),
}

/// Validated execution capabilities for `TalosService`.
/// Non-live modes serve management/catalog endpoints without starting Providers or creating journals.
#[derive(Clone)]
pub struct ExecutionCapabilities {
    pub(crate) mode: ExecutionMode,
}

impl Default for ExecutionCapabilities {
    fn default() -> Self {
        Self {
            mode: ExecutionMode::Bare,
        }
    }
}

impl ExecutionCapabilities {
    pub fn with_environment(environment: Arc<dyn agent_protocol::NodeEnvironment>) -> Self {
        Self {
            mode: ExecutionMode::Management { environment },
        }
    }

    pub fn management_journal(
        journal: JournalCapabilities,
        management_targets: Arc<HashSet<ProviderInstanceKey>>,
    ) -> Self {
        Self {
            mode: ExecutionMode::ManagementJournal {
                journal,
                management_targets,
            },
        }
    }

    pub fn live(
        journal: JournalCapabilities,
        harnesses: crate::agents::InstanceHarnesses,
        resource_binder: LocalResourceBinder,
        llm_provider_router: Arc<dyn talos_llm_provider::LlmProviderRouter>,
        lifetime: Arc<DropGuard>,
        host_attachment: ExecutionAttachment,
    ) -> Self {
        Self {
            mode: ExecutionMode::Live {
                journal,
                harnesses,
                resource_binder,
                llm_provider_router,
                lifetime,
                host_attachment,
            },
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    #[allow(clippy::too_many_arguments)]
    pub fn for_provider<P: talos_agent::AgentProvider>(
        provider_kind: talos_types::AgentProviderKind,
        bound_agent_id: Option<&str>,
        provider: P,
        execution_store: Arc<talos_store::SqliteExecutionStore>,
        services: talos_agent::AgentHarnessServices,
        environment: Arc<dyn agent_protocol::NodeEnvironment>,
        worktrees: Arc<crate::workspace::WorktreeService>,
        config: Arc<RwLock<talos_config::Config>>,
        peer_id: impl Into<String>,
    ) -> Self {
        let key = ProviderInstanceKey::for_session(provider_kind, bound_agent_id);
        let harness = talos_harness::create_agent_harness(
            provider_kind,
            bound_agent_id,
            provider,
            execution_store.clone(),
            services,
        );
        let data_dir = config
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .talos_paths()
            .data_dir
            .clone();
        Self {
            mode: ExecutionMode::TestFixture(Box::new(TestExecutionCapabilities {
                execution_store: Some(execution_store),
                harnesses: Some(crate::agents::InstanceHarnesses::new(vec![(key, harness)])),
                config: Some(config),
                worktrees: Some(worktrees),
                session_gate: Some(SessionGate::new(data_dir.join("execution-admission"))),
                environment: Some(environment),
                peer_id: Some(peer_id.into()),
                ..Default::default()
            })),
        }
    }

    #[cfg(test)]
    pub(crate) fn from_test_fixture(fixture: TestExecutionCapabilities) -> Self {
        Self {
            mode: ExecutionMode::TestFixture(Box::new(fixture)),
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn test_fixture(&self) -> Option<&TestExecutionCapabilities> {
        match &self.mode {
            ExecutionMode::TestFixture(fixture) => Some(fixture),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn test_fixture_mut(&mut self) -> &mut TestExecutionCapabilities {
        if !matches!(self.mode, ExecutionMode::TestFixture(_)) {
            let previous = std::mem::replace(&mut self.mode, ExecutionMode::Bare);
            let fixture = match previous {
                ExecutionMode::Bare => TestExecutionCapabilities::default(),
                ExecutionMode::Management { environment } => TestExecutionCapabilities {
                    environment: Some(environment),
                    ..Default::default()
                },
                _ => unreachable!("test_fixture_mut only promotes Bare or Management capabilities"),
            };
            self.mode = ExecutionMode::TestFixture(Box::new(fixture));
        }
        match &mut self.mode {
            ExecutionMode::TestFixture(fixture) => fixture,
            _ => unreachable!(),
        }
    }

    fn journal(&self) -> Option<&JournalCapabilities> {
        match &self.mode {
            ExecutionMode::ManagementJournal { journal, .. }
            | ExecutionMode::Live { journal, .. } => Some(journal),
            _ => None,
        }
    }

    pub(crate) fn stop_token(&self) -> CancellationToken {
        match &self.mode {
            ExecutionMode::Live {
                host_attachment, ..
            } => host_attachment.stop_token(),
            _ => CancellationToken::new(),
        }
    }

    pub(crate) fn execution_store(&self) -> Option<&Arc<talos_store::SqliteExecutionStore>> {
        if let Some(j) = self.journal() {
            return Some(&j.execution_store);
        }
        #[cfg(any(test, feature = "test-support"))]
        if let Some(f) = self.test_fixture() {
            return f.execution_store.as_ref();
        }
        None
    }

    #[cfg(test)]
    pub(crate) fn harnesses(&self) -> Option<&crate::agents::InstanceHarnesses> {
        match &self.mode {
            ExecutionMode::Live { harnesses, .. } => Some(harnesses),
            #[cfg(any(test, feature = "test-support"))]
            ExecutionMode::TestFixture(f) => f.harnesses.as_ref(),
            _ => None,
        }
    }

    pub(crate) fn management_targets(&self) -> Option<&Arc<HashSet<ProviderInstanceKey>>> {
        match &self.mode {
            ExecutionMode::ManagementJournal {
                management_targets, ..
            } => Some(management_targets),
            #[cfg(any(test, feature = "test-support"))]
            ExecutionMode::TestFixture(f) => f.management_targets.as_ref(),
            _ => None,
        }
    }

    pub(crate) fn config(&self) -> Option<&Arc<RwLock<talos_config::Config>>> {
        if let Some(j) = self.journal() {
            return Some(&j.config);
        }
        #[cfg(any(test, feature = "test-support"))]
        if let Some(f) = self.test_fixture() {
            return f.config.as_ref();
        }
        None
    }

    pub(crate) fn worktrees(&self) -> Option<&Arc<crate::workspace::WorktreeService>> {
        if let Some(j) = self.journal() {
            return Some(&j.worktrees);
        }
        #[cfg(any(test, feature = "test-support"))]
        if let Some(f) = self.test_fixture() {
            return f.worktrees.as_ref();
        }
        None
    }

    pub(crate) fn session_gate(&self) -> SessionGate {
        if let Some(journal) = self.journal() {
            return journal.session_gate.clone();
        }
        #[cfg(any(test, feature = "test-support"))]
        if let Some(fixture) = self.test_fixture() {
            return fixture.session_gate.clone().unwrap_or_else(|| {
                fixture
                    .config
                    .as_ref()
                    .map_or_else(SessionGate::ephemeral, |cfg| {
                        let data_dir = cfg
                            .read()
                            .expect("Execution config lock")
                            .talos_paths()
                            .data_dir
                            .clone();
                        SessionGate::new(data_dir.join("execution-admission"))
                    })
            });
        }
        SessionGate::ephemeral()
    }

    pub(crate) fn session_owner(&self) -> Option<&talos_run_control::SessionOwner> {
        if let Some(j) = self.journal() {
            return Some(&j.session_owner);
        }
        #[cfg(any(test, feature = "test-support"))]
        if let Some(f) = self.test_fixture() {
            return f.session_owner.as_ref();
        }
        None
    }

    pub(crate) fn environment(&self) -> Option<&Arc<dyn agent_protocol::NodeEnvironment>> {
        match &self.mode {
            ExecutionMode::Management { environment } => Some(environment),
            ExecutionMode::ManagementJournal { journal, .. }
            | ExecutionMode::Live { journal, .. } => Some(&journal.environment),
            #[cfg(any(test, feature = "test-support"))]
            ExecutionMode::TestFixture(f) => f.environment.as_ref(),
            ExecutionMode::Bare => None,
        }
    }

    pub(crate) fn peer_id(&self) -> Option<&str> {
        if let Some(j) = self.journal() {
            return Some(j.peer_id.as_str());
        }
        #[cfg(any(test, feature = "test-support"))]
        if let Some(f) = self.test_fixture() {
            return f.peer_id.as_deref();
        }
        None
    }

    pub(crate) fn live_scheduler(
        &self,
    ) -> Option<(Arc<DropGuard>, Arc<crate::automation::SessionScheduler>)> {
        self.live_attachment()
            .map(|(attachment, lifetime)| (lifetime, attachment.inner.scheduler.clone()))
    }

    pub(crate) fn live_attachment(&self) -> Option<(ExecutionAttachment, Arc<DropGuard>)> {
        match &self.mode {
            ExecutionMode::Live {
                host_attachment,
                lifetime,
                ..
            } => Some((host_attachment.clone(), lifetime.clone())),
            _ => None,
        }
    }
}

pub(crate) struct StartTurnPatch {
    pub model_selection: Option<talos_types::ModelSelection>,
    pub user_permission_mode: Option<talos_types::UserPermissionMode>,
    pub current_directory: Option<std::path::PathBuf>,
}

pub(crate) struct TurnSubmission {
    pub input: AgentUserInput,
    pub intent: AgentRunIntent,
    pub git_placement: Option<talos_types::GitPlacement>,
    pub start_patch: Option<StartTurnPatch>,
}

pub(crate) fn admission_conflict(error: &TalosError) -> bool {
    matches!(
        error.error_code(),
        ErrorCode::ActiveTurnRunning | ErrorCode::Conflict | ErrorCode::IdempotencyConflict
    )
}

pub(crate) fn validate_retry_request(request: &TurnRetryParams) -> TalosResult<()> {
    if request.client_message_id.trim().is_empty() {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "client_message_id is required".to_string(),
        ));
    }
    if request.retry_of_message_id.trim().is_empty() {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "retry_of_message_id is required".to_string(),
        ));
    }
    Ok(())
}

pub(crate) fn retry_idempotency_key(request: &TurnRetryParams) -> String {
    format!(
        "retry_{}_{}",
        request.client_message_id, request.retry_of_message_id
    )
}

pub(crate) fn turn_submission_hash(
    session_id: &str,
    input: &AgentUserInput,
) -> TalosResult<String> {
    let canonical = serde_json::json!({
        "session_id": session_id,
        "input": input,
    });
    let bytes = serde_json::to_vec(&canonical).map_err(|err| {
        TalosError::internal_with_source(
            "Failed to serialize the turn request; technical details were withheld.",
            err,
        )
    })?;
    let digest = Sha256::digest(bytes);
    Ok(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}

pub(crate) fn start_turn_hash(
    request: &talos_types::StartTurnRequest,
    provider_kind: talos_types::AgentProviderKind,
    bound_agent_id: Option<&str>,
) -> TalosResult<String> {
    #[derive(serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Fingerprint<'a> {
        node_id: &'a Option<String>,
        session_id: &'a str,
        input: &'a AgentUserInput,
        git_placement: &'a Option<talos_types::GitPlacement>,
        model_selection: &'a Option<talos_types::ModelSelection>,
        user_permission_mode: &'a Option<talos_types::UserPermissionMode>,
        project_id: &'a Option<String>,
        current_directory: &'a Option<std::path::PathBuf>,
        client_request_id: &'a Option<String>,
        provider_kind: talos_types::AgentProviderKind,
        #[serde(skip_serializing_if = "Option::is_none")]
        bound_agent_id: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        requested_provider_kind: &'a Option<talos_types::AgentProviderKind>,
    }
    let fingerprint = Fingerprint {
        node_id: &request.node_id,
        session_id: &request.session_id,
        input: &request.input,
        git_placement: &request.git_placement,
        model_selection: &request.model_selection,
        user_permission_mode: &request.user_permission_mode,
        project_id: &request.project_id,
        current_directory: &request.current_directory,
        client_request_id: &request.client_request_id,
        provider_kind,
        bound_agent_id,
        requested_provider_kind: &request.provider_kind,
    };
    let bytes = serde_json::to_vec(&fingerprint).map_err(|error| {
        TalosError::internal_with_source(
            "Failed to serialize the turn request; technical details were withheld.",
            error,
        )
    })?;
    let digest = Sha256::digest(bytes);
    Ok(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}

impl ExecutionCapabilities {
    pub(super) fn into_runtime(
        self,
        ownership: Arc<RwLock<crate::sessions::SessionExecutionOwnership>>,
    ) -> (
        ExecutionCore,
        crate::turns::queue::SessionMessageQueueService,
        Option<Arc<dyn talos_llm_provider::LlmProviderRouter>>,
    ) {
        let queue_limit = self.config().map_or(10, |cfg| {
            cfg.read()
                .expect("Execution config lock")
                .agent
                .message_queue
                .max_messages_per_session
        });
        let session_gate = self.session_gate();
        #[cfg(any(test, feature = "test-support"))]
        let message_queue = self
            .test_fixture()
            .and_then(|fixture| fixture.message_queue.clone())
            .unwrap_or_else(|| {
                crate::turns::queue::SessionMessageQueueService::new(queue_limit)
                    .expect("validated queue capacity")
            });
        #[cfg(not(any(test, feature = "test-support")))]
        let message_queue = crate::turns::queue::SessionMessageQueueService::new(queue_limit)
            .expect("validated queue capacity");
        let mut core = ExecutionCore::new(session_gate, ownership);
        let mut router = None;
        let workspace_lock = |worktrees: Arc<crate::workspace::WorktreeService>| -> Arc<talos_agent::AgentWorkspaceLock> {
            Arc::new(move || {
                let worktrees = worktrees.clone();
                Box::pin(async move { worktrees.execution_guard().await })
            })
        };
        let apply_journal = |core: &mut ExecutionCore, j: JournalCapabilities| {
            core.execution_store = Some(j.execution_store);
            core.config = Some(j.config);
            core.workspace_lock = Some(workspace_lock(j.worktrees));
            core.environment = Some(j.environment);
        };
        match self.mode {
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
                host_attachment,
                ..
            } => {
                apply_journal(&mut core, journal);
                core.harnesses = Some(harnesses);
                core.resource_binder = Some(resource_binder);
                router = Some(llm_provider_router);
                core.stopped = host_attachment.stop_token();
            }
            #[cfg(any(test, feature = "test-support"))]
            ExecutionMode::TestFixture(fixture) => {
                core.execution_store = fixture.execution_store;
                core.harnesses = fixture.harnesses;
                core.management_targets = fixture.management_targets;
                core.config = fixture.config;
                core.workspace_lock = fixture.worktrees.map(workspace_lock);
                core.environment = fixture.environment;
                router = fixture.llm_provider_router;
                core.test_faults = fixture.test_faults;
            }
        }
        (core, message_queue, router)
    }
}

impl talos_harness::subagent::ChildExecution for ExecutionAttachment {
    fn active(
        &self,
        parent: &agent_protocol::AgentSessionContext,
    ) -> TalosResult<(talos_harness::Execution, super::LocalResourceBinder)> {
        let (lifetime, turns) = self.active_execution()?;
        let resources = self.resources().clone();
        let execution = turns.execution();
        let parent = parent.clone();
        // Nested control calls upgrade both weak references again during admission.
        // Keep the original attachment alive only for this child operation.
        let bind: LocalResourceBinder = Arc::new(move |session| {
            let _lifetime = &lifetime;
            let result = turns
                .core
                .ensure_active()
                .and_then(|()| resources.inherit(&parent, talos_types::LOCAL_COMPUTER_ID, session));
            Box::pin(std::future::ready(result))
        });
        Ok((execution, bind))
    }
}
