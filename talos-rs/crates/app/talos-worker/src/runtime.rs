use std::path::Path;
use std::sync::{Arc, RwLock};

use crate::manager::plugins::{McpCredentialStore, PluginManagerService};
use crate::workspace::{MemoryService, UserWorkspaceMemoryService};
use agent_protocol::AgentHarness;
use agent_protocol::AttachmentReader;
use talos_agent_provider_kernel::SkillRootsResolver;
use talos_agent_store::memory::MemoryStore;
use talos_config::{AgentKernelConfig, Config};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_llm_provider::{LlmProviderRouter, ModelRef, ReloadableLlmProviderRouter};
use talos_tools::{
    register_core_local_tools, register_network_tools, register_subagent_tools, ToolImageStore,
    ToolRegistry, WorkerToolEnvironment,
};
use talos_tools_sandbox::{SandboxRuntimePaths, ToolSandbox};

use crate::{create_llm_provider, mcp::prepare as prepare_mcp};

#[derive(Clone)]
pub struct TalosWorkerResources {
    pub attachment_reader: Arc<dyn AttachmentReader>,
    pub tool_image_store: Arc<dyn ToolImageStore>,
    pub session_owner: Option<String>,
}

/// One Agent execution runtime shared by embedded and standalone hosts.
#[derive(Clone)]
pub struct TalosWorker {
    pub(crate) resource_bindings: crate::resource_binding::ResourceBindings,
    pub(crate) system_info: talos_types::NodeSystemInfo,
    pub(crate) router: crate::agent::AgentRouter,
    pub(crate) agents: crate::definitions::AgentDefinitions,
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
    background_tasks: Arc<talos_guard_task::GuardTasks>,
    pub(crate) execution_store: Arc<talos_agent_store::WorkerExecutionStore>,
    worktrees: Arc<crate::workspace::WorkerWorktreeService>,
    pub(crate) execution_namespace: Arc<crate::startup::RuntimeLease>,
    pub(crate) execution_boundary: Arc<std::sync::Mutex<Option<crate::rpc_host::WorkerBoundary>>>,
    pub(crate) delivery_admission: Arc<crate::session_delivery::DeliveryAdmissionRuntime>,
    pub(crate) delivery_drain: Arc<crate::session_delivery_drain::SessionDeliveryDrainState>,
    pub(crate) queue_owner_leases: Arc<crate::session_delivery_drain::QueueOwnerLeases>,
}

impl TalosWorker {
    pub async fn build(config: Config, resources: TalosWorkerResources) -> TalosResult<Self> {
        Self::build_with_browser_host(config, resources, talos_types::BrowserHostKind::Native).await
    }

    /// The composition root selects the unbundled host policy. Protected packaged
    /// resources extend Server and Native hosts; Desktop keeps its injected backend.
    pub async fn build_with_browser_host(
        config: Config,
        resources: TalosWorkerResources,
        host: talos_types::BrowserHostKind,
    ) -> TalosResult<Self> {
        let startup = crate::WorkerStartup::exclusive(&config)?;
        Self::build_with_startup(
            config,
            resources,
            host,
            startup,
            agent_protocol::SessionScanScope::All,
        )
        .await
    }

    pub async fn build_personal(
        config: Config,
        resources: TalosWorkerResources,
        host: talos_types::BrowserHostKind,
    ) -> TalosResult<Self> {
        let startup = crate::WorkerStartup::personal(&config).await?;
        let worker = Self::build_with_startup(
            config,
            resources,
            host,
            startup,
            agent_protocol::SessionScanScope::All,
        )
        .await?;
        worker.start_acp_provisioning();
        Ok(worker)
    }

    /// Construct manual admission fixtures without ever enabling the background drain.
    #[cfg(test)]
    pub(crate) async fn build_manual_delivery(
        config: Config,
        resources: TalosWorkerResources,
        startup: crate::WorkerStartup,
    ) -> TalosResult<Self> {
        Self::build_with_startup(
            config,
            resources,
            talos_types::BrowserHostKind::Native,
            startup,
            agent_protocol::SessionScanScope::Disabled,
        )
        .await
    }

    pub(crate) fn start_acp_provisioning(&self) {
        #[cfg(feature = "acp-provisioning")]
        self.agents.start_provisioning(&self.background_tasks);
    }

    async fn build_with_startup(
        config: Config,
        resources: TalosWorkerResources,
        host: talos_types::BrowserHostKind,
        startup: crate::WorkerStartup,
        delivery_scan_scope: agent_protocol::SessionScanScope,
    ) -> TalosResult<Self> {
        let (execution_namespace, execution_store) = startup.initialize().await?;
        let queue_owner_leases = Arc::new(crate::session_delivery_drain::QueueOwnerLeases::new(
            config
                .talos_paths()
                .data_dir
                .join("worker")
                .join("queue-owners"),
        ));
        let worktrees = Arc::new(crate::workspace::WorkerWorktreeService::new(
            execution_store.clone(),
            config.talos_paths().talos_home.clone(),
        ));
        let local_history = Arc::new(crate::execution_history::WorkerExecutionHistory(
            execution_store.clone(),
        ));
        let resource_dir = std::env::var_os("TALOS_RESOURCE_DIR").map(std::path::PathBuf::from);
        let host = crate::browser_host::select_host(host, resource_dir.as_deref());
        let active_config = Arc::new(RwLock::new(config.clone()));
        let provider_config = active_config.clone();
        let provider_router = Arc::new(ReloadableLlmProviderRouter::new(Arc::new(
            move |model_ref: &ModelRef| {
                let mut config = provider_config
                    .read()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone();
                config.llm.provider = model_ref.provider.trim().to_ascii_lowercase();
                config.llm.model = model_ref.id.clone();
                create_llm_provider(&config)
            },
        )));
        let llm_provider_router: Arc<dyn LlmProviderRouter> = provider_router.clone();

        let system_info = talos_system_info::collect().await?;
        let sandbox = ToolSandbox::with_runtime_paths(sandbox_runtime_paths(&config));
        let tool_environment = WorkerToolEnvironment::discover(
            &config.agent.kernel.tools.environment.path_prepend,
            Path::new(&config.agent.kernel.workspace_dir),
        )
        .await;
        // Capture the account PATH before adding tool-only ripgrep recovery directories.
        let provider_env =
            crate::definition_factory::provider_environment(&config, &tool_environment);
        let tool_environment = if std::env::var_os("TALOS_WORKER_PACKAGING")
            .is_some_and(|packaging| packaging == "official-container")
        {
            tool_environment.with_packaged_ripgrep()
        } else {
            tool_environment.with_native_ripgrep(
                &config.talos_paths().talos_home,
                system_info.hostname.as_deref(),
            )
        };
        let model_config = active_config.clone();
        let tool_registry = Arc::new(
            ToolRegistry::new_with_sandbox(sandbox)
                .with_worker_environment(tool_environment)
                .with_subagent_models(move || {
                    let config = model_config
                        .read()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    talos_types::resolve_model_catalog(&config.llm)
                }),
        );
        let delivery_drain =
            Arc::new(crate::session_delivery_drain::SessionDeliveryDrainState::default());
        tool_registry.set_session_control(Arc::new(
            crate::session_tool::WorkerSessionToolControl {
                store: execution_store.clone(),
                config: active_config.clone(),
                drain: delivery_drain.clone(),
            },
        ));
        tool_registry.set_worktree_control(Arc::new(crate::worktree::WorkerWorktreeToolControl(
            worktrees.clone(),
        )));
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
                        .expect("worker config lock poisoned");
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
                // Optional Browser failure leaves the Worker available for repair.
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
            crate::resource_binding::ResourceBindings::new(local_history.clone());
        let definition_factory = crate::definition_factory::DefinitionFactory {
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
        let execution_boundary = Arc::new(std::sync::Mutex::new(None));
        let router = crate::agent::AgentRouter::default();
        let agents = crate::definitions::AgentDefinitions::new(definition_factory, router.clone())?;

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
            crate::output_logs::OutputLogMaintenance::new(active_config.clone()),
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
        );
        let delivery_admission = Arc::new(crate::session_delivery::DeliveryAdmissionRuntime {
            execution_store: execution_store.clone(),
            delivery_gate: crate::session_delivery::SessionDeliveryGate::default(),
            agents: agents.clone(),
            router: router.clone(),
            config: active_config.clone(),
            resource_bindings: resource_bindings.clone(),
            execution_namespace: execution_namespace.clone(),
        });
        // Set the initial policy before registering the run-on-start drain task.
        delivery_drain.set_scan_scope(delivery_scan_scope);
        let worker = Self {
            execution_store,
            worktrees,
            execution_namespace,
            execution_boundary,
            delivery_admission,
            delivery_drain: delivery_drain.clone(),
            queue_owner_leases,
            background_tasks,
            system_info,
            resource_bindings,
            router,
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
        };
        let drain_handle = worker.background_tasks.register(
            talos_guard_task::GuardTaskSpec {
                name: "session_delivery_drain",
                interval: crate::session_delivery_drain::DELIVERY_DRAIN_INTERVAL,
                run_on_start: true,
            },
            crate::session_delivery_drain::SessionDeliveryDrainTask::new(&worker),
        )?;
        delivery_drain.set_wake_handle(drain_handle);
        Ok(worker)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn execution_store(&self) -> Arc<talos_agent_store::WorkerExecutionStore> {
        self.execution_store.clone()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn environment(&self) -> Arc<dyn agent_protocol::WorkerEnvironment> {
        Arc::new(self.manager())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn manager(&self) -> crate::manager::Manager {
        let owner = self
            .execution_boundary
            .lock()
            .expect("Worker boundary lock")
            .as_ref()
            .map(|boundary| boundary.host.session_owner());
        self.build_manager(owner)
    }

    pub(crate) fn build_manager(
        &self,
        owner: Option<talos_run_control::SessionOwner>,
    ) -> crate::manager::Manager {
        crate::manager::Manager::new(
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

    pub fn with_files(self, files: Arc<crate::manager::files::FileService>) -> TalosResult<Self> {
        files.set_history(self.execution_store.clone());
        self.resource_bindings
            .files
            .set(files)
            .map_err(|_| TalosError::internal("Worker files already installed"))?;
        Ok(self)
    }

    pub fn browser(&self) -> Arc<talos_browser::BrowserRuntime> {
        self.browser.clone()
    }

    pub(crate) fn harnesses(&self) -> Vec<(String, Arc<dyn AgentHarness>)> {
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

    /// Stop only this physical Worker's executions, preserving resources and source reads.
    /// The owning coordinator performs final Harness teardown after product delivery drains.
    pub async fn stop_execution(&self, timeout: std::time::Duration) -> TalosResult<()> {
        self.delivery_drain.begin_stop();
        let deadline = tokio::time::Instant::now() + timeout;
        for (_, harness) in self.harnesses() {
            harness
                .stop_execution(deadline.saturating_duration_since(tokio::time::Instant::now()))
                .await?;
        }
        if self.has_unfinished_executions().await? {
            return Err(TalosError::internal(
                "Worker execution facts remain unfinished after stopping.",
            ));
        }
        Ok(())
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
        let mut result = self
            .shutdown_background_tasks()
            .await
            .inspect_err(talos_logging::report_error);
        result = result.and(
            self.shutdown_harnesses(std::time::Duration::from_secs(5))
                .await,
        );
        let browser = self
            .browser
            .shutdown()
            .await
            .inspect_err(talos_logging::report_error);
        result
            .and(browser)
            .and(self.plugin_manager.shutdown_mcp().await)
    }

    /// Shut down the current Worker harness set within one shared deadline.
    pub async fn shutdown_harnesses(&self, timeout: std::time::Duration) -> TalosResult<()> {
        let deadline = tokio::time::Instant::now() + timeout;
        for (_, harness) in self.harnesses() {
            let remaining = deadline
                .checked_duration_since(tokio::time::Instant::now())
                .ok_or_else(|| {
                    TalosError::new(ErrorCode::Timeout, "Worker Agent shutdown timed out.")
                })?;
            harness
                .shutdown(remaining)
                .await
                .inspect_err(talos_logging::report_error)?;
        }
        Ok(())
    }

    /// Stop and join node-local maintenance without closing Harnesses owned by a coordinator.
    /// Embedded hosts must call this before releasing Plugin resources or the data directory.
    pub async fn shutdown_background_tasks(&self) -> TalosResult<()> {
        self.delivery_drain.begin_stop();
        self.queue_owner_leases.release_all();
        self.background_tasks.shutdown().await
    }
}

#[derive(Clone)]
pub(crate) struct WorkerSkillRootsResolver {
    pub(crate) plugins: PluginManagerService,
}

impl SkillRootsResolver for WorkerSkillRootsResolver {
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
