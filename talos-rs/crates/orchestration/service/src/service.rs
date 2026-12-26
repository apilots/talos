use std::sync::Arc;

use talos_auth::{AuthService, UserService};
use talos_store::project::ProjectStore;
use talos_store::session::SessionStore;
use talos_types::TalosConfig;

use crate::access::ResourceAccessService;
use crate::sessions::SessionService;
use crate::turns::TurnService;
use crate::{
    AccountService, FileGateway, ManagementHost, TimelineEventService, TimelineSubscriptionService,
};

pub type ServiceResult<T> = talos_error::TalosResult<T>;

/// Local journal queries stop with their execution host. Committed writes use
/// their existing transaction and settlement rules instead.
pub(crate) async fn while_running<T>(
    stopped: &tokio_util::sync::CancellationToken,
    operation: impl std::future::Future<Output = ServiceResult<T>>,
) -> ServiceResult<T> {
    tokio::select! {
        biased;
        _=stopped.cancelled()=>Err(talos_error::TalosError::new(talos_error::ErrorCode::ServiceUnavailable,"Execution entry has stopped.")),
        result=operation=>result,
    }
}

#[derive(Clone)]
pub struct TalosService {
    pub(crate) agent_metadata: Option<Arc<dyn talos_store::agent::AgentStore>>,
    pub(crate) file_preview_base_url: Option<String>,
    pub(crate) file_previews: Arc<
        std::sync::Mutex<
            std::collections::HashMap<String, Arc<crate::file::preview::PreviewGrant>>,
        >,
    >,
    pub(crate) desktop_ingress: Arc<std::sync::RwLock<Option<Arc<dyn crate::DesktopIngress>>>>,
    pub(crate) desktop_routes:
        Arc<std::sync::Mutex<std::collections::HashMap<[u8; 32], crate::desktop::ViewerRoute>>>,
    pub(crate) management_host: Arc<std::sync::RwLock<Option<std::sync::Weak<dyn ManagementHost>>>>,
    pub(crate) oauth_relay_origin: String,
    pub(crate) runtime_policy: talos_types::RuntimePolicy,
    pub(crate) oauth_routes: Arc<
        std::sync::Mutex<
            std::collections::HashMap<[u8; 32], Arc<crate::plugins::oauth_relay::McpRelayRoute>>,
        >,
    >,
    pub(crate) oauth_capacity: Arc<tokio::sync::Semaphore>,
    pub(crate) access: ResourceAccessService,
    pub(crate) projects: Arc<dyn ProjectStore>,
    pub(crate) sessions: Arc<SessionService>,
    pub account: AccountService,
    pub nodes: crate::NodeAccess,
    pub(crate) turns: Arc<TurnService>,
    pub events: TimelineSubscriptionService,
    #[cfg(test)]
    pub(crate) message_queue: crate::SessionMessageQueueService,
    #[cfg(test)]
    pub(crate) test_runtime: crate::test_support::runtime::TestRuntimeSlot,
    pub files: Arc<FileGateway>,
    pub(crate) execution_gate: Arc<agent_protocol::KeyedLocks>,
    pub(crate) native_jobs: Arc<std::sync::OnceLock<Arc<crate::automation::NativeJobService>>>,
    pub(crate) session_automation: Option<Arc<crate::automation::SessionAutomationService>>,
    pub(crate) product_automation:
        Arc<std::sync::OnceLock<talos_store::automation::goal_loop::SqliteAutomationStore>>,
    pub(crate) execution_host: Option<Arc<dyn crate::turns::LocalExecutionPort>>,
}

impl TalosService {
    /// Stop product admission and detach independent remote observations without
    /// cancelling their execution. Local delivery remains joined by drain.
    pub fn begin_execution_drain(&self) {
        self.turns.begin_execution_drain();
    }

    /// The host stops product admissions and scheduling first, keeping the source
    /// Harness and model resources available until product delivery finishes.
    pub async fn drain_execution_delivery(&self) {
        self.turns.drain_execution_delivery().await;
    }

    pub async fn reconcile_interrupted_deliveries(&self) -> ServiceResult<usize> {
        self.turns.reconcile_interrupted_deliveries().await
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_coordinator_id(&self, peer_id: String) {
        self.sessions.set_coordinator_id(peer_id);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_session_owner(&self, owner: talos_run_control::SessionOwner) {
        self.sessions.set_session_owner(owner);
    }

    pub fn start_session_automation(&self) -> ServiceResult<()> {
        if let (Some(host), Some(automation)) = (&self.execution_host, &self.session_automation) {
            host.clone().start_automation(automation.clone());
        }
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn seed_waiting_marker(
        &self,
        identity: &talos_agent_api::AgentTurnRef,
        peer: &str,
    ) -> ServiceResult<()> {
        self.turns.core.seed_waiting_marker(identity, peer).await
    }

    #[cfg(test)]
    pub(crate) fn turns(&self) -> &Arc<TurnService> {
        &self.turns
    }

    #[cfg(test)]
    pub(crate) fn sessions(&self) -> &Arc<SessionService> {
        &self.sessions
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        nodes: impl Into<crate::NodeAccess>,
        session_store: Arc<dyn SessionStore>,
        project_store: Arc<dyn ProjectStore>,
        event_service: Arc<TimelineEventService>,
        base_config: TalosConfig,
        auth_service: Arc<dyn AuthService>,
        user_service: Arc<dyn UserService>,
    ) -> Self {
        Self::assemble(
            nodes,
            session_store,
            project_store,
            event_service,
            base_config,
            auth_service,
            user_service,
            crate::turns::ExecutionCapabilities::default(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_execution_capabilities(
        nodes: impl Into<crate::NodeAccess>,
        session_store: Arc<dyn SessionStore>,
        project_store: Arc<dyn ProjectStore>,
        event_service: Arc<TimelineEventService>,
        base_config: TalosConfig,
        auth_service: Arc<dyn AuthService>,
        user_service: Arc<dyn UserService>,
        capabilities: crate::turns::ExecutionCapabilities,
    ) -> ServiceResult<Self> {
        let attachment = capabilities.host_attachment().cloned();
        let service = Self::assemble(
            nodes,
            session_store,
            project_store,
            event_service,
            base_config,
            auth_service,
            user_service,
            capabilities,
        );
        if let Some(attachment) = attachment {
            let (Some(host), Some(automation)) =
                (&service.execution_host, &service.session_automation)
            else {
                return Err(talos_error::TalosError::internal(
                    "Live execution services are incomplete.",
                ));
            };
            attachment.attach_services(host, &service.turns, automation)?;
        }
        Ok(service)
    }

    #[allow(clippy::too_many_arguments)]
    fn assemble(
        nodes: impl Into<crate::NodeAccess>,
        session_store: Arc<dyn SessionStore>,
        project_store: Arc<dyn ProjectStore>,
        event_service: Arc<TimelineEventService>,
        base_config: TalosConfig,
        auth_service: Arc<dyn AuthService>,
        user_service: Arc<dyn UserService>,
        capabilities: crate::turns::ExecutionCapabilities,
    ) -> Self {
        let nodes = nodes.into();
        let sessions = Arc::new(SessionService::new(
            session_store.clone(),
            project_store.clone(),
            Some(nodes.clone()),
            &capabilities,
        ));
        let event_service =
            Arc::new(event_service.with_readers(session_store.clone(), &capabilities));
        let execution_gate = nodes.admission_gates();
        let access = ResourceAccessService::with_services(
            sessions.clone(),
            project_store.clone(),
            Some(nodes.clone()),
        );
        let execution_host = capabilities.host().cloned();
        let execution_store = capabilities.execution_store().cloned();
        let environment = capabilities.environment().cloned();
        let turns = Arc::new(TurnService::new(
            capabilities,
            event_service.clone(),
            sessions.clone(),
            execution_gate.clone(),
        ));
        let session_automation = execution_store.map(|store| {
            Arc::new(crate::automation::SessionAutomationService::new(
                talos_store::SqliteExecutionAutomationStore::new(store.clone()),
                store,
                sessions.clone(),
                turns.clone(),
                crate::automation::local_skills(environment),
            ))
        });
        let files = Arc::new(FileGateway::new(
            base_config.storage.files.limits.clone(),
            access.clone(),
        ));
        Self {
            agent_metadata: None,
            file_preview_base_url: base_config.storage.files.preview_base_url.clone(),
            file_previews: Default::default(),
            management_host: Default::default(),
            native_jobs: Default::default(),
            session_automation,
            product_automation: Default::default(),
            execution_host,
            oauth_relay_origin: base_config.cloud.agent_base_url.clone(),
            runtime_policy: talos_types::RuntimePolicy::SharedServer,
            oauth_routes: Arc::default(),
            oauth_capacity: Arc::new(tokio::sync::Semaphore::new(32)),
            desktop_ingress: Default::default(),
            desktop_routes: Default::default(),
            nodes: nodes.clone(),
            access,
            projects: project_store,
            sessions: sessions.clone(),
            account: AccountService::new(
                auth_service,
                user_service,
                base_config.cloud.api_base_url.clone(),
            ),
            turns,
            events: TimelineSubscriptionService::new(event_service.clone()),
            #[cfg(test)]
            message_queue: crate::SessionMessageQueueService::new(10).unwrap(),
            #[cfg(test)]
            test_runtime: Default::default(),
            files,
            execution_gate,
        }
    }

    /// Product assembly fixes execution ownership and browser callback policy.
    pub fn with_runtime_policy(mut self, policy: talos_types::RuntimePolicy) -> Self {
        self.runtime_policy = policy;
        self.events
            .set_shared_home(policy == talos_types::RuntimePolicy::PersonalDesktop);
        self.access.set_runtime_policy(policy);
        Arc::make_mut(&mut self.files).set_runtime_policy(policy);
        self
    }

    pub(crate) async fn local_environment(
        &self,
        actor: &crate::Actor,
        node_id: Option<&str>,
    ) -> ServiceResult<Arc<dyn agent_protocol::NodeEnvironment>> {
        let node = self
            .connect_selected_computer(actor, node_id.unwrap_or(talos_types::LOCAL_COMPUTER_ID))
            .await?;
        self.access.local_environment(actor, &node).await
    }
}

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;
