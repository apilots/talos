use std::sync::atomic::Ordering;

use talos_agent_api::{AgentMessageBlockContent, AgentTurnRef};

use super::harness::user_message;
pub use super::harness::{
    context, open_journal, session_params, FakeMode, FakeProvider, TEST_AGENT_ID,
};
use talos_agent::{
    AgentHarness, AgentInputParams, AgentInterruptParams, AgentProgressEventReceiver,
    AgentRunExecution, AgentRunParams, AgentRunSettlementReceiver,
};

pub fn run_params(identity: AgentTurnRef, message_id: &str) -> AgentRunParams {
    AgentRunParams {
        session_input: None,
        subagent_limit: None,
        command: None,
        automation_origin: None,
        context: context(identity.clone()),
        input: user_message(&identity, message_id),
        intent: agent_protocol::AgentRunIntent::Start,
    }
}

pub fn input_params(identity: &AgentTurnRef, message_id: &str) -> AgentInputParams {
    AgentInputParams {
        session_input: None,
        command: None,
        provider_kind: talos_types::AgentProviderKind::Kernel,
        bound_agent_id: Some(TEST_AGENT_ID.into()),
        identity: identity.clone(),
        input: user_message(identity, message_id),
    }
}

pub fn interrupt_params(identity: AgentTurnRef) -> AgentInterruptParams {
    AgentInterruptParams {
        provider_kind: talos_types::AgentProviderKind::Kernel,
        bound_agent_id: Some(TEST_AGENT_ID.into()),
        identity,
    }
}

pub(crate) async fn commit(
    run: AgentRunExecution,
) -> (AgentProgressEventReceiver, AgentRunSettlementReceiver) {
    run.admission
        .permit
        .consume()
        .await
        .expect("start Provider");
    (run.events, run.settlement)
}

/// Drive the same admission boundary over the library, TLS and reverse Connect.
pub async fn start_live(
    client: &dyn AgentHarness,
    provider: &FakeProvider,
    params: AgentRunParams,
) -> (AgentProgressEventReceiver, AgentRunSettlementReceiver) {
    let run = client.start(params).await.expect("admit run");
    assert!(!provider.started.load(Ordering::Acquire));
    let streams = commit(run).await;
    provider.wait_started().await;
    streams
}

pub async fn deliver_input(
    client: &dyn AgentHarness,
    provider: &FakeProvider,
    params: AgentInputParams,
) {
    let input = client.submit_input(params).await.expect("admit input");
    assert!(!provider.input_received.load(Ordering::Acquire));
    input
        .permit
        .consume()
        .await
        .expect("commit input admission");
}

pub fn response_params(
    identity: AgentTurnRef,
    message_id: &str,
    action_id: &str,
) -> AgentRunParams {
    let mut params = run_params(identity, message_id);
    params.intent = agent_protocol::AgentRunIntent::RespondUserAction;
    params
        .input
        .blocks
        .push(talos_agent_api::AgentMessageBlock {
            block_id: format!("{message_id}-response"),
            status: talos_agent_api::AgentMessageBlockStatus::Completed,
            started_at: 1,
            completed_at: Some(1),
            content: AgentMessageBlockContent::UserContent(
                talos_agent_api::AgentUserContent::UserActionResponse {
                    action_id: action_id.into(),
                    response: talos_types::UserActionResponse::Question(
                        talos_types::QuestionAnswer::FreeForm {
                            text: "Continue".into(),
                        },
                    ),
                },
            ),
        });
    params
}

#[cfg(test)]
pub(crate) struct TestExecutionPort {
    pub(crate) session_owner: talos_run_control::SessionOwner,
    pub(crate) session_gate: crate::turns::SessionGate,
    pub(crate) binder: crate::turns::LocalResourceBinder,
    pub(crate) finished: tokio_util::sync::CancellationToken,
    pub(crate) scheduler_stop: tokio_util::sync::CancellationToken,
    pub(crate) scheduler: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
}

#[cfg(test)]
impl TestExecutionPort {
    pub(crate) fn new(home: &std::path::Path) -> Self {
        Self {
            session_owner: talos_run_control::SessionOwner::new(
                home.join("session-locks"),
                talos_error::SessionOwnerKind::Server,
            ),
            session_gate: crate::turns::SessionGate::new(home.join("execution-admission")),
            binder: std::sync::Arc::new(|_| Box::pin(async { Ok(Box::new(()) as Box<dyn Send>) })),
            finished: tokio_util::sync::CancellationToken::new(),
            scheduler_stop: tokio_util::sync::CancellationToken::new(),
            scheduler: std::sync::Mutex::new(None),
        }
    }

    pub(crate) fn has_automation_scheduler(&self) -> bool {
        self.scheduler
            .lock()
            .expect("scheduler lock")
            .as_ref()
            .is_some_and(|handle| !handle.is_finished())
    }

    pub(crate) async fn shutdown(&self) -> talos_error::TalosResult<()> {
        self.finished.cancel();
        self.scheduler_stop.cancel();
        let handle = self.scheduler.lock().expect("scheduler lock").take();
        if let Some(handle) = handle {
            let _ = handle.await;
        }
        Ok(())
    }
}

#[cfg(test)]
impl crate::turns::LocalExecutionPort for TestExecutionPort {
    fn is_finished(&self) -> bool {
        self.finished.is_cancelled()
    }
    fn local_resources(&self) -> crate::turns::LocalResourceBinder {
        self.binder.clone()
    }
    fn child_resources(
        &self,
        _parent: agent_protocol::AgentSessionContext,
    ) -> crate::turns::LocalResourceBinder {
        self.binder.clone()
    }
    fn start_automation(
        self: std::sync::Arc<Self>,
        automation: std::sync::Arc<crate::automation::SessionAutomationService>,
    ) {
        let mut slot = self.scheduler.lock().expect("scheduler lock");
        if self.finished.is_cancelled() || self.scheduler_stop.is_cancelled() || slot.is_some() {
            return;
        }
        let weak_self = std::sync::Arc::downgrade(&self);
        let weak_automation = std::sync::Arc::downgrade(&automation);
        let stopped = self.scheduler_stop.clone();
        *slot = Some(tokio::spawn(async move {
            let mut timer = tokio::time::interval(std::time::Duration::from_secs(1));
            timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            timer.tick().await;
            loop {
                tokio::select! {
                    _ = stopped.cancelled() => return,
                    _ = timer.tick() => {}
                }
                let (Some(host), Some(automation)) =
                    (weak_self.upgrade(), weak_automation.upgrade())
                else {
                    return;
                };
                let _ = automation
                    .scan_automation_at(&host.binder, chrono::Utc::now().timestamp())
                    .await;
            }
        }));
    }
}

#[cfg(test)]
pub(crate) struct TestAgentFactory {
    pub(crate) config: std::sync::Arc<std::sync::RwLock<talos_config::Config>>,
    pub(crate) store: std::sync::Arc<talos_store::SqliteExecutionStore>,
    pub(crate) plugins: crate::plugins::PluginManagerService,
    pub(crate) env: std::collections::BTreeMap<String, String>,
    pub(crate) provider: FakeProvider,
}

#[cfg(test)]
impl crate::agents::RuntimeAgentFactory for TestAgentFactory {
    fn config(&self) -> &std::sync::Arc<std::sync::RwLock<talos_config::Config>> {
        &self.config
    }
    fn execution_store(&self) -> &std::sync::Arc<talos_store::SqliteExecutionStore> {
        &self.store
    }
    fn plugin_manager(&self) -> &crate::plugins::PluginManagerService {
        &self.plugins
    }
    fn provider_env(&self) -> &std::collections::BTreeMap<String, String> {
        &self.env
    }
    fn launch_environment(
        &self,
        launch: &talos_config::ExternalAgentLaunchConfig,
    ) -> std::collections::BTreeMap<String, String> {
        launch.env.clone()
    }
    fn prepare(
        &self,
        definition: talos_agent::AgentDefinition,
        _config: &talos_config::Config,
        binder: &mut crate::agents::ProviderBinder,
    ) -> talos_error::TalosResult<crate::agents::AgentRuntime> {
        binder.bind(self.provider.clone());
        Ok(crate::agents::AgentRuntime::new(
            definition,
            std::sync::Arc::new(|_, _| Ok(crate::config::ConfigReloadPlan::new(|| {}))),
        ))
    }
    fn prepare_provider(
        &self,
        kind: talos_types::AgentProviderKind,
        _config: &talos_config::Config,
        binder: &mut crate::agents::ProviderBinder,
    ) -> talos_error::TalosResult<crate::agents::ProviderRuntime> {
        binder.bind(self.provider.clone());
        Ok(crate::agents::ProviderRuntime::new(
            kind,
            std::sync::Arc::new(|_| Ok(crate::config::ConfigReloadPlan::new(|| {}))),
        ))
    }
    fn check_provider(
        &self,
        _kind: talos_types::AgentProviderKind,
        _env: &std::collections::BTreeMap<String, String>,
    ) -> Option<talos_types::AgentProviderUnavailableReason> {
        None
    }
}

#[cfg(test)]
pub(crate) struct TestDefinitionsRuntime {
    pub(crate) config: std::sync::Arc<std::sync::RwLock<talos_config::Config>>,
    pub(crate) store: std::sync::Arc<talos_store::SqliteExecutionStore>,
    pub(crate) definitions: crate::agents::AgentDefinitions,
    pub(crate) harnesses: crate::agents::InstanceHarnesses,
    pub(crate) manager: std::sync::Arc<crate::computer::Manager>,
    pub(crate) port: std::sync::Arc<TestExecutionPort>,
    pub(crate) attachment: crate::turns::ExecutionAttachment,
    pub(crate) worktrees: std::sync::Arc<crate::workspace::WorktreeService>,
}

#[cfg(test)]
impl TestDefinitionsRuntime {
    pub(crate) async fn open(home: &std::path::Path, config: talos_config::Config) -> Self {
        let paths = config.talos_paths();
        if let Some(parent) = paths.sqlite_db.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let storage = std::sync::Arc::new(
            talos_storage::SqliteStorage::new_with_max_connections(
                paths.sqlite_db.to_str().expect("UTF-8 SQLite path"),
                1,
            )
            .await
            .unwrap(),
        );
        crate::test_support::run_test_migrations(storage.pool()).await;
        let store = std::sync::Arc::new(talos_store::test_fixtures::store_from_pool(
            &paths.sqlite_db,
            storage.pool().clone(),
        ));
        let plugins = crate::plugins::PluginManagerService::with_manager(
            talos_plugin::PluginManager::with_state_store(
                config.agent.kernel.plugins.clone(),
                talos_plugin::PluginStateStore::new(home.join("plugins")),
            ),
        );
        let config_lock = std::sync::Arc::new(std::sync::RwLock::new(config.clone()));
        let factory = std::sync::Arc::new(TestAgentFactory {
            config: config_lock.clone(),
            store: store.clone(),
            plugins: plugins.clone(),
            env: std::collections::BTreeMap::new(),
            provider: FakeProvider::new(FakeMode::Immediate),
        });
        let harnesses = crate::agents::InstanceHarnesses::default();
        let definitions = crate::agents::AgentDefinitions::new(factory, harnesses.clone()).unwrap();
        let worktrees = std::sync::Arc::new(crate::workspace::WorktreeService::new(
            store.clone(),
            config.talos_paths().talos_home.clone(),
        ));
        let port = std::sync::Arc::new(TestExecutionPort::new(home));
        let attachment = crate::turns::ExecutionAttachment::default();
        let host_port: std::sync::Arc<dyn crate::turns::LocalExecutionPort> = port.clone();
        attachment.attach_host(&host_port).unwrap();
        let config_store = std::sync::Arc::new(talos_config::YamlConfigStore::with_env_path(
            config.source_path(),
            config.talos_paths().env_file,
        ));
        let defs_hook = definitions.clone();
        let cfg_hook = config_lock.clone();
        let config_service = crate::config::ConfigService::new(
            config_store,
            plugins.execution_gate(),
            std::sync::Arc::new(move |_| {
                let next = cfg_hook.read().unwrap().reload()?;
                let plan = defs_hook.prepare_config(next.clone())?;
                let cfg_hook = cfg_hook.clone();
                Ok(crate::config::ConfigReloadPlan::new(move || {
                    *cfg_hook.write().unwrap() = next;
                    plan.publish();
                }))
            }),
        );
        let manager = std::sync::Arc::new(
            crate::computer::Manager::new(config_lock.clone(), Some(home.to_path_buf()))
                .with_session_owner(Some(port.session_owner.clone()))
                .with_execution_history(store.clone())
                .with_agent_definitions(definitions.clone())
                .with_worktrees(worktrees.clone())
                .with_plugin_manager(plugins)
                .with_config_service(config_service),
        );
        Self {
            config: config_lock,
            store,
            definitions,
            harnesses,
            manager,
            port,
            attachment,
            worktrees,
        }
    }

    pub(crate) fn with_files(mut self, files: std::sync::Arc<crate::file::FileService>) -> Self {
        files.set_history(self.store.clone());
        self.manager = std::sync::Arc::new(
            crate::computer::Manager::new(self.config.clone(), None)
                .with_files(Some(files))
                .with_session_owner(Some(self.port.session_owner.clone()))
                .with_execution_history(self.store.clone())
                .with_agent_definitions(self.definitions.clone())
                .with_worktrees(self.worktrees.clone()),
        );
        self
    }

    pub(crate) fn agent_definitions(&self) -> crate::agents::AgentDefinitions {
        self.definitions.clone()
    }

    pub(crate) fn execution_store(&self) -> std::sync::Arc<talos_store::SqliteExecutionStore> {
        self.store.clone()
    }

    pub(crate) fn harnesses(
        &self,
    ) -> Vec<(
        talos_agent::ProviderInstanceKey,
        std::sync::Arc<dyn AgentHarness>,
    )> {
        self.definitions.harnesses()
    }

    pub(crate) fn manager(&self) -> std::sync::Arc<crate::computer::Manager> {
        self.manager.clone()
    }

    pub(crate) fn environment(&self) -> std::sync::Arc<dyn agent_protocol::NodeEnvironment> {
        crate::computer::LocalEnvironment::build(
            self.manager.clone(),
            self.port.session_gate.clone(),
            Some(self.store.clone()),
            self.port.session_owner.clone(),
            self.port.finished.clone(),
            false,
        )
    }

    pub(crate) fn capabilities(&self, peer_id: &str) -> crate::ExecutionCapabilities {
        crate::ExecutionCapabilities::live(
            crate::turns::JournalCapabilities {
                execution_store: self.store.clone(),
                config: self.config.clone(),
                worktrees: self.worktrees.clone(),
                session_gate: self.port.session_gate.clone(),
                session_owner: self.port.session_owner.clone(),
                environment: self.environment(),
                peer_id: peer_id.to_owned(),
            },
            self.harnesses.clone(),
            self.port.binder.clone(),
            std::sync::Arc::new(talos_llm_provider::ReloadableLlmProviderRouter::new(
                std::sync::Arc::new(|_| {
                    Err(talos_error::TalosError::internal("unused test llm router"))
                }),
            )),
            self.port.finished.clone(),
            self.port.clone(),
            self.attachment.clone(),
        )
    }

    pub(crate) async fn shutdown(&self) -> talos_error::TalosResult<()> {
        self.port.shutdown().await?;
        let _ = self
            .definitions
            .drain_retired(std::time::Duration::from_secs(5))
            .await;
        for (_, h) in self.definitions.harnesses() {
            let _ = h.shutdown(std::time::Duration::from_secs(5)).await;
        }
        Ok(())
    }
}
