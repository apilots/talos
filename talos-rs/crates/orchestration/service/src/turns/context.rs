use std::collections::HashSet;
use std::sync::{Arc, RwLock};

use agent_protocol::{AgentCommandIdentity, AgentRunIntent};
use sha2::{Digest, Sha256};
use talos_agent::ProviderInstanceKey;
use talos_agent_api::AgentUserInput;
use talos_error::{ErrorCode, TalosError, TalosResult};

use super::session_gate::SessionGate;
use super::AgentExecutionDriver;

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

pub type ResourceGuardFuture = agent_protocol::AgentFuture<'static, TalosResult<Box<dyn Send>>>;
pub type LocalResourceBinder =
    Arc<dyn Fn(&agent_protocol::AgentSessionContext) -> ResourceGuardFuture + Send + Sync>;
pub(crate) type QueueResourceBinder =
    Arc<dyn Fn(&agent_protocol::AgentSessionContext, &str) -> ResourceGuardFuture + Send + Sync>;
pub(crate) type TurnBeforeCommit = Box<
    dyn FnOnce(
            &agent_protocol::AgentContext,
            &str,
        ) -> agent_protocol::AgentFuture<'static, TalosResult<Box<dyn Send>>>
        + Send,
>;
pub(crate) type QueueBeforeCommit =
    agent_protocol::AgentFuture<'static, TalosResult<Box<dyn Send>>>;
pub(crate) type MaintenanceBeforeCommit = agent_protocol::AgentFuture<'static, TalosResult<()>>;

#[cfg(any(test, feature = "test-support"))]
pub(crate) type BeforeGateReleaseHook = Arc<
    dyn Fn(&talos_types::AgentTurnRef) -> agent_protocol::AgentFuture<'static, ()> + Send + Sync,
>;

pub(crate) trait LocalExecutionPort: Send + Sync {
    fn is_finished(&self) -> bool;
    fn driver(&self) -> TalosResult<AgentExecutionDriver>;
    fn install_execution_driver(self: Arc<Self>, driver: AgentExecutionDriver);
    fn local_resources(&self) -> LocalResourceBinder;
    fn child_resources(&self, parent: agent_protocol::AgentSessionContext) -> LocalResourceBinder;
    fn install_automation(
        &self,
        automation: std::sync::Weak<crate::automation::SessionAutomationService>,
    );
    fn session_automation(&self) -> TalosResult<Arc<crate::automation::SessionAutomationService>>;
    fn start_automation(
        self: Arc<Self>,
        automation: Arc<crate::automation::SessionAutomationService>,
    );
}

/// Injected optional execution capabilities for `TalosService`.
/// When `execution_store` and `harnesses` are `None` (management-only mode),
/// management and catalog calls work while Turn requests fail with `ServiceUnavailable`.
#[derive(Clone, Default)]
pub struct ExecutionCapabilities {
    pub(crate) execution_store: Option<Arc<talos_store::SqliteExecutionStore>>,
    pub(crate) harnesses: Option<crate::agents::InstanceHarnesses>,
    pub(crate) management_targets: Option<Arc<HashSet<ProviderInstanceKey>>>,
    pub(crate) config: Option<Arc<RwLock<talos_config::Config>>>,
    pub(crate) worktrees: Option<Arc<crate::workspace::WorktreeService>>,
    pub(crate) resource_binder: Option<LocalResourceBinder>,
    pub(crate) session_gate: Option<SessionGate>,
    pub(crate) session_owner: Option<talos_run_control::SessionOwner>,
    pub(crate) environment: Option<Arc<dyn agent_protocol::NodeEnvironment>>,
    pub(crate) host: Option<Arc<dyn LocalExecutionPort>>,
    pub(crate) peer_id: Option<String>,
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) message_queue: Option<crate::turns::queue::SessionMessageQueueService>,
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) test_faults: Option<Arc<crate::test_support::runtime::TestExecutionFaults>>,
}

impl ExecutionCapabilities {
    pub fn with_environment(environment: Arc<dyn agent_protocol::NodeEnvironment>) -> Self {
        Self {
            environment: Some(environment),
            ..Self::default()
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
        let harness = super::invocation::create_agent_harness(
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
            execution_store: Some(execution_store),
            harnesses: Some(crate::agents::InstanceHarnesses::new(vec![(key, harness)])),
            config: Some(config),
            worktrees: Some(worktrees),
            session_gate: Some(SessionGate::new(data_dir.join("execution-admission"))),
            environment: Some(environment),
            peer_id: Some(peer_id.into()),
            ..Self::default()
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
