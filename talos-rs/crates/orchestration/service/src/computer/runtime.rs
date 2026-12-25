use std::path::Path;
use std::sync::{Arc, RwLock};

use crate::plugins::{McpCredentialStore, PluginManagerService};
use crate::workspace::{MemoryService, UserWorkspaceMemoryService};
use agent_protocol::AgentHarness;
use agent_protocol::AttachmentReader;
use talos_agent_provider_kernel::SkillRootsResolver;
use talos_config::{AgentKernelConfig, Config};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_llm_provider::{LlmProviderRouter, ModelRef, ReloadableLlmProviderRouter};
use talos_store::memory::MemoryStore;
use talos_tools::{
    register_core_local_tools, register_network_tools, register_subagent_tools, ToolEnvironment,
    ToolImageStore, ToolRegistry,
};
use talos_tools_sandbox::{SandboxRuntimePaths, ToolSandbox};

use crate::plugins::mcp::prepare as prepare_mcp;

pub type LlmProviderFactory =
    Arc<dyn Fn(&Config) -> TalosResult<Arc<dyn talos_llm_provider::LlmProvider>> + Send + Sync>;

#[derive(Clone)]
pub struct SessionResources {
    pub attachment_reader: Arc<dyn AttachmentReader>,
    pub tool_image_store: Arc<dyn ToolImageStore>,
    pub session_owner: Option<String>,
}

/// One Agent execution runtime shared by Server and Desktop hosts.
#[derive(Clone)]
pub struct ExecutionRuntime {
    pub(crate) resource_bindings: crate::turns::resources::ResourceBindings,
    pub(crate) system_info: talos_types::NodeSystemInfo,
    pub(crate) harnesses: crate::agents::InstanceHarnesses,
    pub(crate) agents: crate::agents::definitions::AgentDefinitions,
    config: Arc<RwLock<Config>>,
    #[cfg(any(test, feature = "test-support"))]
    tool_registry: Arc<ToolRegistry>,
    plugin_manager: PluginManagerService,
    memory_service: MemoryService,
    user_workspace_memory: Arc<UserWorkspaceMemoryService>,
    mcp: Arc<talos_mcp::TalosMcpRuntime>,
    browser: Arc<talos_browser::BrowserRuntime>,
    mcp_credentials: McpCredentialStore,
    config_service: crate::config::ConfigService,
    pub(crate) llm_provider_router: Arc<dyn LlmProviderRouter>,
    background_tasks: Arc<talos_guard_task::GuardTasks>,
    pub(crate) execution_store: Arc<talos_store::SqliteExecutionStore>,
    pub(crate) worktrees: Arc<crate::workspace::WorktreeService>,
    pub(crate) execution_namespace: Arc<crate::computer::startup::RuntimeLease>,
    pub(crate) execution_host:
        Arc<std::sync::Mutex<Option<Arc<crate::computer::host::ExecutionHost>>>>,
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
) -> Arc<crate::workspace::WorktreeService> {
    let talos_home = config
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .talos_paths()
        .talos_home
        .clone();
    let worktrees = crate::workspace::WorktreeService::new(store.clone(), talos_home)
        .with_branch_name_generator(crate::turns::builtin_model::worktree_name_generator(
            config, router,
        ));
    #[cfg(any(feature = "acp-provisioning", feature = "acp-antigravity"))]
    let worktrees = worktrees.with_directory_change_check({
        let bindings: Arc<dyn talos_agent_provider_acp::AcpBindingStore> =
            Arc::new(crate::agents::binding::SqliteAcpBindingStore(store));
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
        let startup = crate::computer::ExecutionStartup::exclusive(&config)?;
        let execution = Self::build_with_startup(
            config,
            resources,
            host,
            resource_dir,
            llm_provider_factory,
            startup,
        )
        .await?;
        execution.start_acp_provisioning();
        Ok(execution)
    }

    pub async fn build_personal(
        config: Config,
        resources: SessionResources,
        host: talos_types::BrowserHostKind,
        resource_dir: Option<std::path::PathBuf>,
        llm_provider_factory: LlmProviderFactory,
    ) -> TalosResult<Self> {
        let startup = crate::computer::ExecutionStartup::personal(&config).await?;
        let execution = Self::build_with_startup(
            config,
            resources,
            host,
            resource_dir,
            llm_provider_factory,
            startup,
        )
        .await?;
        execution.start_acp_provisioning();
        Ok(execution)
    }

    pub(crate) fn start_acp_provisioning(&self) {
        #[cfg(feature = "acp-provisioning")]
        self.agents.start_provisioning(&self.background_tasks);
    }

    async fn build_with_startup(
        config: Config,
        resources: SessionResources,
        host: talos_types::BrowserHostKind,
        resource_dir: Option<std::path::PathBuf>,
        llm_provider_factory: LlmProviderFactory,
        startup: crate::computer::ExecutionStartup,
    ) -> TalosResult<Self> {
        let (execution_namespace, execution_store) = startup.initialize().await?;
        let local_history = Arc::new(crate::turns::history::ExecutionHistory(
            execution_store.clone(),
        ));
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
        let tool_environment = ToolEnvironment::discover(
            &config.agent.kernel.tools.environment.path_prepend,
            Path::new(&config.agent.kernel.workspace_dir),
        )
        .await;
        // Capture the account PATH before adding tool-only ripgrep recovery directories.
        let provider_env = crate::agents::factory::provider_environment(&config, &tool_environment);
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
        tool_registry.set_worktree_control(Arc::new(
            crate::workspace::worktree::WorktreeToolControl(worktrees.clone()),
        ));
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
            .with_live_config(active_config.clone());
        memory_service.rebuild_known_scopes().await?;
        tool_registry.set_memory_reader(Arc::new(memory_service.clone()));
        let user_workspace_memory = Arc::new(UserWorkspaceMemoryService::new());
        tool_registry.set_user_workspace_memory_writer(user_workspace_memory.clone());

        let resource_bindings =
            crate::turns::resources::ResourceBindings::new(local_history.clone());
        tool_registry.set_session_control(Arc::new(crate::turns::tools::SessionToolControl {
            store: execution_store.clone(),
            attachment: resource_bindings.attachment.clone(),
        }));
        let definition_factory = crate::agents::factory::DefinitionFactory {
            provider_env,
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
        let harnesses = crate::agents::InstanceHarnesses::default();
        let agents = crate::agents::definitions::AgentDefinitions::new(
            Arc::new(definition_factory),
            harnesses.clone(),
        )?;

        let background_tasks = Arc::new(talos_guard_task::GuardTasks::default());
        let output_logs_changed = background_tasks.register(
            talos_guard_task::GuardTaskSpec {
                name: "bash_output_cleanup",
                interval: std::time::Duration::from_secs(
                    config
                        .agent
                        .kernel
                        .tools
                        .bash
                        .output_log
                        .cleanup_interval_secs,
                ),
                run_on_start: true,
            },
            crate::workspace::output_logs::OutputLogMaintenance::new(active_config.clone()),
        )?;
        background_tasks.register(
            talos_guard_task::GuardTaskSpec {
                name: "official_browser_bootstrap",
                interval: std::time::Duration::from_secs(300),
                run_on_start: true,
            },
            OfficialBrowserBootstrap(plugin_manager.clone()),
        )?;
        let config_service = crate::config::service(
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
            system_info,
            resource_bindings,
            harnesses,
            agents,
            config: active_config,
            #[cfg(any(test, feature = "test-support"))]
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

    pub async fn verify_anonymous_profile_owner(&self, user: &str) -> TalosResult<()> {
        self.execution_store
            .verify_anonymous_profile_owner(user)
            .await
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn execution_store(&self) -> Arc<talos_store::SqliteExecutionStore> {
        self.execution_store.clone()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn environment(&self) -> Arc<dyn agent_protocol::NodeEnvironment> {
        Arc::new(self.manager())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn manager(&self) -> crate::computer::Manager {
        let owner = self
            .execution_host
            .lock()
            .expect("Execution host lock")
            .as_ref()
            .map(|host| host.session_owner());
        self.build_manager(owner)
    }

    pub(crate) fn build_manager(
        &self,
        owner: Option<talos_run_control::SessionOwner>,
    ) -> crate::computer::Manager {
        crate::computer::Manager::new(
            self.config.clone(),
            std::env::var_os("HOME").map(std::path::PathBuf::from),
        )
        .with_files(self.resource_bindings.files.get().cloned())
        .with_session_owner(owner)
        .with_execution_history(self.execution_store.clone())
        .with_agent_definitions(self.agent_definitions())
        .with_worktrees(self.worktrees.clone())
        .with_user_workspace_memory(self.user_workspace_memory.clone())
        .with_memory_service(self.memory_service.clone())
        .with_plugin_manager(self.plugin_manager.clone())
        .with_config_service(self.config_service.clone())
        .with_browser(self.browser.clone())
    }

    pub fn with_files(self, files: Arc<crate::file::FileService>) -> TalosResult<Self> {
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

    #[cfg(any(test, feature = "test-support"))]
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

    #[cfg(any(test, feature = "test-support"))]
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
        let result = self
            .shutdown_background_tasks()
            .await
            .inspect_err(talos_logging::report_error);
        let result = combine_shutdown_error(
            result,
            self.shutdown_harnesses(std::time::Duration::from_secs(5))
                .await,
        );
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

    pub(crate) fn agent_definitions(&self) -> crate::agents::definitions::AgentDefinitions {
        self.agents.clone()
    }

    pub fn local_environment(
        &self,
        host: &crate::computer::ExecutionHost,
    ) -> TalosResult<Arc<dyn agent_protocol::NodeEnvironment>> {
        self.ensure_execution_host(host)?;
        if host.is_finished() {
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Execution entry has stopped.",
            ));
        }
        Ok(crate::computer::local_environment::LocalEnvironment::build(
            host.environment.clone(),
            host.session_gate.clone(),
            Some(self.execution_store.clone()),
            host.session_owner(),
            host.finished.clone(),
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
    pub(crate) plugins: PluginManagerService,
}

impl SkillRootsResolver for PluginSkillRootsResolver {
    fn skill_roots(&self, config: &AgentKernelConfig) -> TalosResult<talos_skills::SkillRoots> {
        self.plugins.skill_roots(&config.skills)
    }
}

fn sandbox_runtime_paths(config: &Config) -> SandboxRuntimePaths {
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
const OFFICIAL_CONTAINER_PACKAGING: &str = "official-container";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RipgrepMode {
    Packaged,
    Native,
}

fn select_ripgrep_mode(packaging: Option<&std::ffi::OsStr>) -> RipgrepMode {
    if packaging.is_some_and(|value| value == OFFICIAL_CONTAINER_PACKAGING) {
        RipgrepMode::Packaged
    } else {
        RipgrepMode::Native
    }
}

fn configure_ripgrep_environment(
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn configure_ripgrep_environment_selects_packaged_or_native() {
        assert_eq!(
            select_ripgrep_mode(Some(std::ffi::OsStr::new("official-container"))),
            RipgrepMode::Packaged
        );
        assert_eq!(select_ripgrep_mode(None), RipgrepMode::Native);
        assert_eq!(
            select_ripgrep_mode(Some(std::ffi::OsStr::new("custom"))),
            RipgrepMode::Native
        );

        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let root =
            talos_tools_sandbox::AbsolutePathBuf::new(workspace.path().canonicalize().unwrap())
                .unwrap();
        let sandbox_env =
            talos_tools_sandbox::ToolSandboxEnvironment::local(vec![root], Vec::new()).unwrap();
        let base = ToolEnvironment::discover(&[], workspace.path()).await;
        for (packaging, expected_mode) in [
            (
                Some(std::ffi::OsStr::new(OFFICIAL_CONTAINER_PACKAGING)),
                RipgrepMode::Packaged,
            ),
            (None, RipgrepMode::Native),
        ] {
            assert_eq!(select_ripgrep_mode(packaging), expected_mode);
            let env = configure_ripgrep_environment(base.clone(), home.path(), None, packaging);
            let sandbox =
                ToolSandbox::with_runtime_paths(sandbox_runtime_paths(&Config::default()));
            let registry = ToolRegistry::new_with_sandbox(sandbox).with_tool_environment(env);
            register_core_local_tools(&registry);
            let kernel = AgentKernelConfig {
                workspace_dir: workspace.path().to_string_lossy().into_owned(),
                ..Default::default()
            };
            let context = registry
                .build_context("s1", "u1", Some(Arc::new(kernel)))
                .with_turn_id("test-turn")
                .with_project_root(workspace.path().to_path_buf())
                .with_sandbox_environment(sandbox_env.clone());
            let invocation = registry
                .build_function_invocation(
                    "call-rg",
                    "Grep",
                    serde_json::json!({ "pattern": "needle", "path": "." }),
                )
                .unwrap();
            let outcome = registry
                .execute_invocation_with_context(invocation, context)
                .await;
            if let Err(err) = outcome {
                let message = err.error().to_api_error().message;
                if expected_mode == RipgrepMode::Packaged {
                    assert!(
                        message.contains("rebuild or replace the image"),
                        "{message}"
                    );
                    assert!(!message.contains("Install ripgrep"), "{message}");
                } else {
                    assert!(message.contains("Install ripgrep"), "{message}");
                    assert!(
                        !message.contains("rebuild or replace the image"),
                        "{message}"
                    );
                }
            }
        }
    }
}
