use std::path::Path;
use std::sync::{Arc, OnceLock, RwLock};

use agent_protocol::AgentHarness;
use talos_agent_provider_kernel::SkillRootsResolver;
use talos_config::{AgentKernelConfig, Config};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_llm_provider::{LlmProviderRouter, ModelRef, ReloadableLlmProviderRouter};
use talos_service::agents::{AgentDefinitions, InstanceHarnesses};
use talos_service::computer::{LocalEnvironment, Manager};
use talos_service::config::ConfigService;
use talos_service::file::FileService;
use talos_service::plugins::{prepare_mcp, McpCredentialStore, PluginManagerService};
use talos_service::turns::{
    builtin_model, ExecutionHistory, LocalResourceBinder, ResourceBindings, SessionToolControl,
};
use talos_service::workspace::{
    MemoryService, OutputLogMaintenance, UserWorkspaceMemoryService, WorktreeService,
};
use talos_store::memory::MemoryStore;
use talos_tools::{
    register_core_local_tools, register_network_tools, register_subagent_tools, ToolEnvironment,
    ToolRegistry,
};
use talos_tools_sandbox::{SandboxRuntimePaths, ToolSandbox};

pub use talos_service::turns::SessionResources;

pub type LlmProviderFactory =
    Arc<dyn Fn(&Config) -> TalosResult<Arc<dyn talos_llm_provider::LlmProvider>> + Send + Sync>;

/// One Agent execution runtime shared by Server and Desktop hosts.
#[derive(Clone)]
pub struct ExecutionRuntime {
    pub(crate) harness_gateway: talos_types::harness_gateway::HarnessGateway,
    pub(crate) resource_bindings: ResourceBindings,
    pub(crate) system_info: talos_types::NodeSystemInfo,
    pub(crate) harnesses: InstanceHarnesses,
    pub(crate) agents: AgentDefinitions,
    config: Arc<RwLock<Config>>,
    #[cfg(all(test, feature = "acp-codex"))]
    pub(crate) definition_factory: crate::assembly::factory::DefinitionFactory,
    #[cfg(test)]
    tool_registry: Arc<ToolRegistry>,
    plugin_manager: PluginManagerService,
    pub(crate) memory_service: MemoryService,
    user_workspace_memory: Arc<UserWorkspaceMemoryService>,
    mcp: Arc<talos_mcp::TalosMcpRuntime>,
    browser: Arc<talos_browser::BrowserRuntime>,
    mcp_credentials: McpCredentialStore,
    config_service: ConfigService,
    pub(crate) llm_provider_router: Arc<dyn LlmProviderRouter>,
    background_tasks: Arc<talos_guard_task::GuardTasks>,
    output_logs_changed: Arc<OnceLock<talos_guard_task::GuardTaskHandle>>,
    #[cfg_attr(not(feature = "acp-provisioning"), allow(dead_code))]
    provider_env: std::collections::BTreeMap<String, String>,
    pub(crate) execution_store: Arc<talos_store::SqliteExecutionStore>,
    pub(crate) worktrees: Arc<WorktreeService>,
    pub(crate) execution_namespace: Arc<crate::assembly::startup::RuntimeLease>,
    pub(crate) execution_host:
        Arc<std::sync::Mutex<Option<Arc<crate::assembly::host::ExecutionHost>>>>,
}

pub(crate) fn model_router(
    config: Arc<RwLock<Config>>,
    llm_provider_factory: LlmProviderFactory,
) -> Arc<ReloadableLlmProviderRouter> {
    Arc::new(ReloadableLlmProviderRouter::new(Arc::new(
        move |model_ref: &ModelRef| {
            let mut config = config
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            config.llm.provider = model_ref.provider.trim().to_ascii_lowercase();
            config.llm.model = model_ref.id.clone();
            llm_provider_factory(&config)
        },
    )))
}

pub(crate) fn build_worktree_service(
    store: Arc<talos_store::SqliteExecutionStore>,
    config: Arc<RwLock<Config>>,
    router: Arc<dyn LlmProviderRouter>,
) -> Arc<WorktreeService> {
    let talos_home = config
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .talos_paths()
        .talos_home
        .clone();
    let worktrees = WorktreeService::new(store.clone(), talos_home)
        .with_config_store(Arc::new(super::live_config::LiveSectionConfigStore(
            config.clone(),
        )))
        .with_branch_name_generator(builtin_model::worktree_name_generator(config, router));
    #[cfg(any(feature = "acp-provisioning", feature = "acp-antigravity"))]
    let worktrees = worktrees.with_directory_change_check({
        let bindings: Arc<dyn talos_agent_provider_acp::AcpBindingStore> =
            Arc::new(crate::assembly::binding::SqliteAcpBindingStore(store));
        Arc::new(move |session, target| {
            let bindings = bindings.clone();
            Box::pin(async move {
                talos_agent_provider_acp::check_working_directory_change(
                    bindings.as_ref(),
                    &session,
                    target.as_deref(),
                )
                .await
            })
        })
    });
    Arc::new(worktrees)
}

impl ExecutionRuntime {
    pub fn system_info(&self) -> &talos_types::NodeSystemInfo {
        &self.system_info
    }

    #[cfg(test)]
    pub(crate) async fn build(config: Config, resources: SessionResources) -> TalosResult<Self> {
        Self::build_with_browser_host(
            config,
            resources,
            talos_types::BrowserHostKind::Native,
            std::env::var_os("TALOS_RESOURCE_DIR").map(std::path::PathBuf::from),
            test_llm_provider_factory(),
        )
        .await
    }

    /// The composition root selects the host policy and supplies packaged resources.
    pub async fn build_with_browser_host(
        config: Config,
        resources: SessionResources,
        host: talos_types::BrowserHostKind,
        resource_dir: Option<std::path::PathBuf>,
        llm_provider_factory: LlmProviderFactory,
    ) -> TalosResult<Self> {
        let startup = crate::assembly::ExecutionStartup::exclusive(&config)?;
        Self::build_with_startup(
            config,
            resources,
            host,
            resource_dir,
            llm_provider_factory,
            startup,
        )
        .await
    }

    pub async fn build_personal(
        config: Config,
        resources: SessionResources,
        host: talos_types::BrowserHostKind,
        resource_dir: Option<std::path::PathBuf>,
        llm_provider_factory: LlmProviderFactory,
    ) -> TalosResult<Self> {
        let startup = crate::assembly::ExecutionStartup::personal(&config).await?;
        Self::build_with_startup(
            config,
            resources,
            host,
            resource_dir,
            llm_provider_factory,
            startup,
        )
        .await
    }

    /// Start deferred GuardTasks only after all fallible assembly steps succeed.
    pub fn start_background_tasks(&self) -> TalosResult<()> {
        let cleanup_interval = self
            .config
            .read()
            .expect("Execution config lock poisoned")
            .agent
            .kernel
            .tools
            .bash
            .output_log
            .cleanup_interval_secs;
        let output_logs_changed = self.background_tasks.register(
            talos_guard_task::GuardTaskSpec {
                name: "bash_output_cleanup",
                interval: std::time::Duration::from_secs(cleanup_interval),
                run_on_start: true,
            },
            OutputLogMaintenance::new(self.config.clone()),
        )?;
        let _ = self.output_logs_changed.set(output_logs_changed);
        self.agents
            .register_catalog_prefetch(&self.background_tasks)?;
        self.background_tasks.register(
            talos_guard_task::GuardTaskSpec {
                name: "official_browser_bootstrap",
                interval: std::time::Duration::from_secs(300),
                run_on_start: true,
            },
            OfficialBrowserBootstrap(self.plugin_manager.clone()),
        )?;
        #[cfg(feature = "acp-provisioning")]
        {
            let home = self
                .config
                .read()
                .expect("Execution config lock")
                .talos_paths()
                .talos_home
                .clone();
            if let Some(path) = self.provider_env.get("PATH") {
                crate::assembly::provisioning::register(&self.background_tasks, home, path.clone());
            }
        }
        Ok(())
    }

    async fn build_with_startup(
        config: Config,
        resources: SessionResources,
        host: talos_types::BrowserHostKind,
        resource_dir: Option<std::path::PathBuf>,
        llm_provider_factory: LlmProviderFactory,
        startup: crate::assembly::ExecutionStartup,
    ) -> TalosResult<Self> {
        let (execution_namespace, execution_store) = startup.initialize().await?;
        let local_history = Arc::new(ExecutionHistory(execution_store.clone()));
        let active_config = Arc::new(RwLock::new(config.clone()));
        let provider_router = model_router(active_config.clone(), llm_provider_factory.clone());
        let llm_provider_router: Arc<dyn LlmProviderRouter> = provider_router.clone();
        let worktrees = build_worktree_service(
            execution_store.clone(),
            active_config.clone(),
            llm_provider_router.clone(),
        );

        let system_info = talos_system_info::collect().await?;
        let sandbox = ToolSandbox::with_runtime_paths(sandbox_runtime_paths(&config));
        let harness_gateway = sandbox.harness_gateway();
        let tool_environment = ToolEnvironment::discover(
            &config.agent.kernel.tools.environment.path_prepend,
            Path::new(&config.agent.kernel.workspace_dir),
        )
        .await;
        // Capture the account PATH before adding tool-only ripgrep recovery directories.
        let provider_env =
            crate::assembly::factory::provider_environment(&config, &tool_environment);
        let tool_environment = configure_ripgrep_environment(
            tool_environment,
            &config.talos_paths().talos_home,
            system_info.hostname.as_deref(),
            std::env::var_os(TALOS_PACKAGING_ENV).as_deref(),
        );
        let model_config = active_config.clone();
        let tool_registry = Arc::new(
            ToolRegistry::new_with_sandbox(sandbox)
                .with_tool_environment(tool_environment)
                .with_subagent_models(move || {
                    let config = model_config
                        .read()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    talos_types::resolve_model_catalog(&config.llm)
                }),
        );
        tool_registry.set_worktree_control(worktrees.clone());
        tool_registry.set_image_store(resources.tool_image_store);
        register_core_local_tools(tool_registry.as_ref());
        register_network_tools(tool_registry.as_ref());
        let collaboration_tools_enabled = config.agent.kernel.tools.enable_collaboration_tools;
        if collaboration_tools_enabled {
            register_subagent_tools(tool_registry.as_ref());
        }

        let manager = talos_plugin::PluginManager::with_state_store(
            config.agent.kernel.plugins.clone(),
            talos_plugin::PluginStateStore::new(config.talos_paths().talos_home.join("plugins")),
        )
        .with_max_skill_md_bytes(config.agent.kernel.skills.max_skill_md_bytes);
        let snapshot = resource_dir
            .as_ref()
            .map(|root| root.join("plugins/apilots-mcps"))
            .filter(|root| root.join("source.json").is_file());
        match manager.provision_official_browser(snapshot.as_deref()) {
            Ok(talos_plugin::OfficialBrowserProvision::Ready) => {}
            Ok(talos_plugin::OfficialBrowserProvision::NameConflict) => {
                tracing::warn!(
                    "Official Browser unavailable: an existing plugin uses talos_browser."
                );
            }
            Ok(talos_plugin::OfficialBrowserProvision::Unavailable) => {
                tracing::warn!("Official Browser unavailable: install its official source or supply a pinned MCP snapshot.");
            }
            Err(error) => talos_logging::report_error(&error),
        }
        let enabled_manager = manager.clone();
        let browser = talos_browser::BrowserRuntime::new(
            config.talos_paths().talos_home.clone(),
            host,
            Arc::new(move || enabled_manager.official_browser_enabled()),
        )?;
        if host == talos_types::BrowserHostKind::Docker {
            let resources = resource_dir
                .as_ref()
                .ok_or_else(|| TalosError::internal("Docker Browser resources are missing."))?;
            browser.configure_managed_resources(&resources.join("browser"))?;
        }
        #[cfg(unix)]
        let socket = Some(browser.start_ipc(&config.talos_paths().talos_home).await?);
        #[cfg(not(unix))]
        let socket = None;
        let mcp = Arc::new(talos_mcp::TalosMcpRuntime::with_builtin_browser_socket(
            socket,
        ));
        tool_registry.register_mcp_server(Arc::new(
            talos_tools::McpConnectionManager::from_runtime(mcp.clone())
                .with_browser(browser.clone()),
        ));
        let mcp_credentials =
            McpCredentialStore::new(config.talos_paths().talos_home.join("mcp-credentials"));
        let mcp_for_changes = mcp.clone();
        let credentials_for_changes = mcp_credentials.clone();
        let config_for_changes = active_config.clone();
        let plugin_manager = PluginManagerService::with_manager(manager)
            .with_browser(browser.clone())
            .with_mcp(
                mcp.clone(),
                Arc::new(move |plugins| {
                    let current = config_for_changes
                        .read()
                        .expect("execution config lock poisoned");
                    let prepared = prepare_mcp(
                        &mcp_for_changes,
                        &current.agent.kernel,
                        plugins,
                        &credentials_for_changes,
                    )?;
                    Ok(Box::new(move || prepared.publish()))
                }),
                mcp_credentials.clone(),
            );
        if host == talos_types::BrowserHostKind::Docker {
            if let Err(error) = plugin_manager.initialize_browser_environment().await {
                // Optional Browser failure leaves the execution runtime available for repair.
                talos_logging::report_error(&error);
            }
        }
        let memory_store = Arc::new(
            MemoryStore::open(&config.talos_paths().data_dir.join("memory-index.sqlite")).await?,
        );
        let memory_service = MemoryService::new(config.clone(), memory_store)?
            .with_live_config(active_config.clone())
            .with_session_search(execution_store.clone(), llm_provider_router.clone());
        memory_service.rebuild_known_scopes().await?;
        tool_registry.set_memory_reader(Arc::new(memory_service.clone()));
        let user_workspace_memory = memory_service.workspace_memory();
        tool_registry.set_user_workspace_memory_writer(user_workspace_memory.clone());

        let resource_bindings = ResourceBindings::new(local_history.clone());
        tool_registry.set_session_control(Arc::new(SessionToolControl {
            store: execution_store.clone(),
            attachment: resource_bindings.attachment.clone(),
        }));
        let definition_factory = crate::assembly::factory::DefinitionFactory {
            harness_gateway: harness_gateway.clone(),
            provider_env: provider_env.clone(),
            config: active_config.clone(),
            llm_provider_router: llm_provider_router.clone(),
            tool_registry: tool_registry.clone(),
            plugin_manager: plugin_manager.clone(),
            execution_store: execution_store.clone(),
            resource_bindings: resource_bindings.clone(),
            memory_service: memory_service.clone(),
            user_workspace_memory: user_workspace_memory.clone(),
            attachment_reader: resources.attachment_reader.clone(),
            worktrees: worktrees.clone(),
            browser: browser.clone(),
        };
        let execution_host = Arc::new(std::sync::Mutex::new(None));
        let harnesses = InstanceHarnesses::default();
        let agents =
            AgentDefinitions::open(Arc::new(definition_factory.clone()), harnesses.clone()).await?;

        let background_tasks = Arc::new(talos_guard_task::GuardTasks::default());
        let output_logs_changed = Arc::new(OnceLock::new());
        let config_service = crate::assembly::config_reload::config_service(
            active_config.clone(),
            provider_router.clone(),
            plugin_manager.clone(),
            mcp.clone(),
            mcp_credentials.clone(),
            agents.clone(),
            output_logs_changed.clone(),
            llm_provider_factory,
        );
        Ok(Self {
            execution_store,
            worktrees,
            execution_namespace,
            execution_host,
            background_tasks,
            output_logs_changed,
            provider_env,
            harness_gateway,
            system_info,
            resource_bindings,
            harnesses,
            agents,
            config: active_config,
            #[cfg(all(test, feature = "acp-codex"))]
            definition_factory,
            #[cfg(test)]
            tool_registry,
            plugin_manager,
            memory_service,
            user_workspace_memory,
            mcp,
            browser,
            mcp_credentials,
            config_service,
            llm_provider_router,
        })
    }

    pub fn resource_binder(&self, node_id: impl Into<String>) -> LocalResourceBinder {
        let resources = self.resource_bindings.clone();
        let namespace = self.execution_namespace.clone();
        let node_id = node_id.into();
        Arc::new(move |session| {
            let resources = resources.clone();
            let namespace = namespace.clone();
            let node_id = node_id.clone();
            let session = session.clone();
            Box::pin(async move {
                let resources = resources.bind(&node_id, &session).await?;
                Ok(Box::new((resources, namespace)) as Box<dyn Send>)
            })
        })
    }

    /// Install the original product ports with their persisted invocation-scope check.
    pub fn use_local_resources(
        &self,
        resolver: impl Fn(
                agent_protocol::AgentSessionContext,
            ) -> talos_agent::AgentFuture<'static, TalosResult<SessionResources>>
            + Send
            + Sync
            + 'static,
    ) {
        self.resource_bindings.set_local_resolver(resolver);
    }

    pub async fn verify_anonymous_profile_owner(&self, user: &str) -> TalosResult<()> {
        self.execution_store
            .verify_anonymous_profile_owner(user)
            .await
    }

    #[cfg(test)]
    pub fn execution_store(&self) -> Arc<talos_store::SqliteExecutionStore> {
        self.execution_store.clone()
    }

    #[cfg(test)]
    pub fn environment(&self) -> Arc<dyn agent_protocol::NodeEnvironment> {
        Arc::new(self.manager())
    }

    #[cfg(test)]
    pub fn manager(&self) -> Manager {
        let owner = self
            .execution_host
            .lock()
            .expect("Execution host lock")
            .as_ref()
            .map(|host| host.session_owner());
        self.build_manager(owner)
    }

    pub(crate) fn build_manager(&self, owner: Option<talos_run_control::SessionOwner>) -> Manager {
        Manager::new(
            self.config.clone(),
            std::env::var_os("HOME").map(std::path::PathBuf::from),
        )
        .with_files(self.resource_bindings.files.get().cloned())
        .with_session_owner(owner)
        .with_agent_definitions(self.agent_definitions())
        .with_worktrees(self.worktrees.clone())
        .with_user_workspace_memory(self.user_workspace_memory.clone())
        .with_memory_service(self.memory_service.clone())
        .with_plugin_manager(self.plugin_manager.clone())
        .with_config_service(self.config_service.clone())
        .with_browser(self.browser.clone())
    }

    pub fn with_files(self, files: Arc<FileService>) -> TalosResult<Self> {
        files.set_history(self.execution_store.clone());
        self.resource_bindings
            .files
            .set(files)
            .map_err(|_| TalosError::internal("Execution files already installed"))?;
        Ok(self)
    }

    pub fn browser(&self) -> Arc<talos_browser::BrowserRuntime> {
        self.browser.clone()
    }

    pub(crate) fn harnesses(
        &self,
    ) -> Vec<(talos_agent::ProviderInstanceKey, Arc<dyn AgentHarness>)> {
        self.agents.harnesses()
    }

    pub(crate) fn config(&self) -> Arc<RwLock<Config>> {
        self.config.clone()
    }

    #[cfg(test)]
    pub fn tool_registry(&self) -> Arc<ToolRegistry> {
        self.tool_registry.clone()
    }

    pub fn plugin_manager(&self) -> PluginManagerService {
        self.plugin_manager.clone()
    }

    pub fn activate_mcp(&self) -> TalosResult<()> {
        let config = self
            .config
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let prepared = prepare_mcp(
            &self.mcp,
            &config.agent.kernel,
            self.plugin_manager.mcp_servers()?.servers,
            &self.mcp_credentials,
        )?;
        drop(config);
        self.plugin_manager.recover_credentials();
        prepared.publish();
        Ok(())
    }

    #[cfg(test)]
    pub fn retire_harness_for_test(
        &self,
        agent_id: Option<String>,
        harness: Arc<dyn AgentHarness>,
    ) {
        self.agents.retire_for_test(agent_id, harness);
    }

    /// Stop only this runtime's executions, preserving resources and source reads.
    /// The owning coordinator performs final Harness teardown after product delivery drains.
    pub async fn stop_execution(&self, timeout: std::time::Duration) -> TalosResult<()> {
        let deadline = tokio::time::Instant::now() + timeout;
        let mut result = Ok(());
        for (_, harness) in self.harnesses() {
            let next = harness
                .stop_execution(deadline.saturating_duration_since(tokio::time::Instant::now()))
                .await
                .inspect_err(talos_logging::report_error);
            result = combine_shutdown_error(result, next);
        }
        let retired = self
            .agents
            .stop_retired(deadline.saturating_duration_since(tokio::time::Instant::now()))
            .await
            .inspect_err(talos_logging::report_error);
        result = combine_shutdown_error(result, retired);
        let unfinished = match self.has_unfinished_executions().await {
            Ok(true) => Err(TalosError::internal(
                "Execution facts remain unfinished after stopping.",
            )),
            Ok(false) => Ok(()),
            Err(error) => Err(error),
        };
        combine_shutdown_error(result, unfinished)
    }

    async fn has_unfinished_executions(&self) -> TalosResult<bool> {
        if self.execution_namespace.is_exclusive() {
            return Ok(!self
                .execution_store
                .interrupted_executions()
                .await?
                .is_empty());
        }
        for turn in self.retained_turns() {
            if self.execution_store.is_interrupted_turn(&turn).await? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub async fn shutdown(&self) -> TalosResult<()> {
        self.stop_execution_host().await?;
        self.shutdown_resources(std::time::Duration::from_secs(5))
            .await
    }

    /// Tear down background tasks, harnesses, browser IPC, and MCP servers in one shared path.
    pub(crate) async fn shutdown_resources(&self, timeout: std::time::Duration) -> TalosResult<()> {
        let result = self
            .shutdown_background_tasks()
            .await
            .inspect_err(talos_logging::report_error);
        let result = combine_shutdown_error(result, self.shutdown_harnesses(timeout).await);
        let result = combine_shutdown_error(
            result,
            self.browser
                .shutdown()
                .await
                .inspect_err(talos_logging::report_error),
        );
        combine_shutdown_error(
            result,
            self.plugin_manager
                .shutdown_mcp()
                .await
                .inspect_err(talos_logging::report_error),
        )
    }

    /// Shut down the current execution harness set within one shared deadline.
    pub async fn shutdown_harnesses(&self, timeout: std::time::Duration) -> TalosResult<()> {
        let deadline = tokio::time::Instant::now() + timeout;
        let mut first_error = None;
        if let Err(error) = self.agents.drain_retired(timeout).await {
            talos_logging::report_error(&error);
            first_error = Some(error);
        }
        for (_, harness) in self.harnesses() {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if let Err(error) = harness.shutdown(remaining).await {
                talos_logging::report_error(&error);
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Stop and join node-local maintenance without closing Harnesses owned by a coordinator.
    /// Embedded hosts must call this before releasing Plugin resources or the data directory.
    pub async fn shutdown_background_tasks(&self) -> TalosResult<()> {
        self.background_tasks.shutdown().await
    }

    pub(crate) fn agent_definitions(&self) -> AgentDefinitions {
        self.agents.clone()
    }

    pub fn local_environment(
        &self,
        host: &crate::assembly::host::ExecutionHost,
    ) -> TalosResult<Arc<dyn agent_protocol::NodeEnvironment>> {
        self.ensure_execution_host(host)?;
        if host.is_finished() {
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Execution entry has stopped.",
            ));
        }
        Ok(LocalEnvironment::build(
            host.environment.clone(),
            host.session_gate.clone(),
            Some(self.execution_store.clone()),
            host.session_owner(),
            host.attachment.stop_token(),
            false,
        ))
    }
}

pub(crate) fn combine_shutdown_error(
    first: TalosResult<()>,
    next: TalosResult<()>,
) -> TalosResult<()> {
    match (first, next) {
        (Ok(()), next) => next,
        (Err(error), Ok(())) => Err(error),
        (Err(error), Err(next_error)) => {
            talos_logging::report_error(&next_error);
            Err(error)
        }
    }
}

#[derive(Clone)]
pub(crate) struct PluginSkillRootsResolver {
    pub(crate) gateway: talos_types::harness_gateway::HarnessGateway,
    pub(crate) plugins: PluginManagerService,
    pub(crate) config: Arc<RwLock<Config>>,
}

impl SkillRootsResolver for PluginSkillRootsResolver {
    fn publication_available(&self) -> bool {
        crate::SESSION_ARTIFACTS && self.gateway.available()
    }

    fn skill_roots(&self, config: &AgentKernelConfig) -> TalosResult<talos_skills::SkillRoots> {
        self.plugins.skill_roots(&config.skills)
    }

    fn git_config(&self) -> Option<talos_config::GitConfig> {
        super::live_config::load_live_git_config(&self.config).ok()
    }
}

pub(crate) fn sandbox_runtime_paths(config: &Config) -> SandboxRuntimePaths {
    let configured = config
        .agent
        .kernel
        .tools
        .sandbox_policy
        .platform
        .linux_helper_executable
        .clone();
    let linux_helper_executable = configured.or_else(|| {
        let mut candidate = std::env::current_exe().ok()?;
        candidate.set_file_name("talos-linux-sandbox-launcher");
        candidate.is_file().then_some(candidate)
    });
    SandboxRuntimePaths {
        macos_sandbox_executable: None,
        linux_helper_executable,
    }
}

const TALOS_PACKAGING_ENV: &str = "TALOS_PACKAGING";
pub(crate) const OFFICIAL_CONTAINER_PACKAGING: &str = "official-container";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RipgrepMode {
    Packaged,
    Native,
}

pub(crate) fn select_ripgrep_mode(packaging: Option<&std::ffi::OsStr>) -> RipgrepMode {
    if packaging.is_some_and(|value| value == OFFICIAL_CONTAINER_PACKAGING) {
        RipgrepMode::Packaged
    } else {
        RipgrepMode::Native
    }
}

pub(crate) fn configure_ripgrep_environment(
    tool_environment: ToolEnvironment,
    talos_home: &Path,
    hostname: Option<&str>,
    packaging: Option<&std::ffi::OsStr>,
) -> ToolEnvironment {
    match select_ripgrep_mode(packaging) {
        RipgrepMode::Packaged => tool_environment.with_packaged_ripgrep(),
        RipgrepMode::Native => tool_environment.with_native_ripgrep(talos_home, hostname),
    }
}

struct OfficialBrowserBootstrap(PluginManagerService);
impl talos_guard_task::GuardTask for OfficialBrowserBootstrap {
    async fn run(&self, context: talos_guard_task::GuardTaskContext) -> TalosResult<()> {
        if context.is_cancelled() {
            return Ok(());
        }
        // Source refresh owns blocking filesystem operations. Dropping its future
        // on cancellation would detach those writes from the shutdown join.
        let stop = tokio_util::sync::CancellationToken::new();
        let bootstrap = self.0.bootstrap_official_browser(&stop);
        tokio::pin!(bootstrap);
        tokio::select! {
            result = &mut bootstrap => result,
            _ = context.cancelled() => {
                stop.cancel();
                bootstrap.await
            }
        }
    }
}

#[cfg(test)]
pub(crate) fn test_llm_provider_factory() -> LlmProviderFactory {
    struct TestLlmProvider(String);

    #[async_trait::async_trait]
    impl talos_llm_provider::LlmProvider for TestLlmProvider {
        fn name(&self) -> &str {
            "test-stub"
        }
        fn default_model(&self) -> String {
            self.0.clone()
        }
        async fn chat(
            &self,
            _: talos_llm_provider::ChatRequest,
        ) -> TalosResult<talos_llm_provider::ChatResponse> {
            Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "test stub LLM provider",
            ))
        }
        async fn stream(
            &self,
            _: talos_llm_provider::ChatRequest,
        ) -> TalosResult<talos_llm_provider::ChatStream> {
            Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "test stub LLM provider",
            ))
        }
        async fn stream_model_blocks(
            &self,
            _: talos_llm_provider::ChatRequest,
        ) -> TalosResult<talos_llm_provider::ModelBlockStream> {
            Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "test stub LLM provider",
            ))
        }
    }

    Arc::new(|config| Ok(Arc::new(TestLlmProvider(config.llm.model.clone()))))
}
