//! Composition of one callable Agent definition using the existing execution owners.
use crate::assembly::runtime::PluginSkillRootsResolver;
use agent_protocol::AttachmentReader;
use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};
use talos_agent::{
    AgentDefinition, AgentFuture, AgentResult, AgentUserContentKind, SessionHistoryReadParams,
    SessionHistoryReadTurn, SessionHistoryReader,
};
use talos_agent_provider_kernel::{
    FileKernelSessionArtifactStore, KernelAgentProvider, KernelAgentProviderParams,
    KernelExecutionResources, KernelMemoryProgressStore, KernelResourceResolver,
};
use talos_config::{AgentKernelConfig, AgentProviderConfig, Config, ExternalAgentLaunchConfig};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_llm_provider::LlmProviderRouter;
use talos_service::agents::{
    external_launch, AgentRuntime, ProviderBinder, ProviderConfigPrepare,
    ProviderOnlyConfigPrepare, ProviderRuntime, RuntimeAgentFactory,
};
use talos_service::config::ConfigReloadPlan;
use talos_service::plugins::PluginManagerService;
use talos_service::turns::{builtin_model, ExecutionHistory, ResourceBindings};
use talos_service::workspace::{
    validate_output_log_policy, MemoryService, UserWorkspaceMemoryService, WorktreeService,
};
use talos_tools::ToolRegistry;
use talos_types::AgentProviderKind;

#[derive(Clone)]
pub(crate) struct KernelExecutionHistory(pub(crate) ExecutionHistory);

impl SessionHistoryReader for KernelExecutionHistory {
    fn source_node_id(&self) -> Option<String> {
        self.0.source_node_id()
    }
    fn read(
        &self,
        params: SessionHistoryReadParams,
    ) -> AgentFuture<'_, AgentResult<Vec<SessionHistoryReadTurn>>> {
        self.0.read(params)
    }
    fn fork_messages(
        &self,
        session_id: String,
    ) -> talos_agent::AgentFuture<'_, talos_agent::AgentResult<Vec<talos_agent_api::AgentMessage>>>
    {
        self.0.fork_messages(session_id)
    }
    fn append_supplement(
        &self,
        supplement: talos_agent_api::trajectory::SessionHistorySupplement,
    ) -> AgentFuture<'_, AgentResult<()>> {
        self.0.append_supplement(supplement)
    }
}

#[async_trait::async_trait]
impl KernelMemoryProgressStore for KernelExecutionHistory {
    async fn memory_formation_state(
        &self,
        session_id: &str,
        scope: &talos_memory::MemoryScope,
    ) -> AgentResult<(u64, Option<String>)> {
        self.0 .0.memory_formation_state(session_id, scope).await
    }

    async fn processed_until_event_seq(&self, session_id: &str) -> AgentResult<u64> {
        self.0 .0.memory_progress(session_id).await
    }
    async fn advance_processed_until_event_seq(
        &self,
        session_id: &str,
        expected_until_seq: u64,
        next_until_seq: u64,
    ) -> AgentResult<()> {
        self.0
             .0
            .advance_memory_progress(session_id, expected_until_seq, next_until_seq)
            .await
    }
}

pub(crate) fn kernel_resource_resolver(
    bindings: ResourceBindings,
    history: Arc<KernelExecutionHistory>,
    tools: Arc<ToolRegistry>,
) -> KernelResourceResolver {
    Arc::new(move |context| {
        let (node_id, resources) = bindings.bound_resources(context)?;
        Ok(KernelExecutionResources {
            session_history_reader: bindings.invocation_history(node_id),
            memory_progress_store: history.clone(),
            attachment_reader: resources.attachment_reader.clone(),
            tool_executor: bindings.tool_executor(tools.clone(), context, &resources),
        })
    })
}

/// Default providers run before a specific Agent workspace is selected.
/// Exclude implicit entries from every workspace and forward only PATH.
pub(crate) fn provider_environment(
    config: &Config,
    tool_environment: &talos_tools::ToolEnvironment,
) -> BTreeMap<String, String> {
    let paths = config.talos_paths();
    let roots: Vec<_> = config
        .workspaces
        .definitions
        .iter()
        .map(|workspace| workspace.resolved_root_prefix(&paths))
        .collect();
    let mut roots: Vec<_> = roots.iter().map(|root| root.as_path()).collect();
    roots.push(std::path::Path::new(&config.agent.kernel.workspace_dir));
    BTreeMap::from([("PATH".into(), tool_environment.executable_path(&roots))])
}

#[derive(Clone)]
pub(crate) struct DefinitionFactory {
    pub harness_gateway: talos_types::harness_gateway::HarnessGateway,
    pub provider_env: BTreeMap<String, String>,
    pub config: Arc<RwLock<Config>>,
    pub llm_provider_router: Arc<dyn LlmProviderRouter>,
    pub tool_registry: Arc<ToolRegistry>,
    pub plugin_manager: PluginManagerService,
    pub execution_store: Arc<talos_store::SqliteExecutionStore>,
    pub resource_bindings: ResourceBindings,
    pub memory_service: MemoryService,
    pub user_workspace_memory: Arc<UserWorkspaceMemoryService>,
    pub attachment_reader: Arc<dyn AttachmentReader>,
    pub worktrees: Arc<WorktreeService>,
    pub browser: Arc<talos_browser::BrowserRuntime>,
}
impl DefinitionFactory {
    pub(crate) fn launch_environment(
        &self,
        launch: &ExternalAgentLaunchConfig,
    ) -> BTreeMap<String, String> {
        let mut env = self.provider_env.clone();
        for (key, value) in &launch.env {
            // Windows applies environment overrides case-insensitively.
            let key = if cfg!(windows) && key.eq_ignore_ascii_case("PATH") {
                "PATH"
            } else {
                key
            };
            env.insert(key.to_owned(), value.clone());
        }
        talos_types::harness_gateway::HarnessGateway::clear_overrides(&mut env);
        env
    }

    pub fn prepare(
        &self,
        definition: AgentDefinition,
        config: &Config,
        binder: &mut ProviderBinder,
    ) -> TalosResult<AgentRuntime> {
        self.install_host_hooks(definition.provider_kind(), binder);
        let Some(launch) = external_launch(&definition.provider) else {
            return self.prepare_kernel(definition, config, binder);
        };
        let kind = definition.provider_kind();
        let prepare_config = external_config_prepare(kind, launch.clone());
        #[cfg(any(
            feature = "acp-codex",
            feature = "acp-antigravity",
            feature = "acp-pi",
            feature = "acp-claude"
        ))]
        if let Some(provider) = self.prepare_acp(config, kind, launch)? {
            binder.bind(provider);
        }

        Ok(AgentRuntime::new(definition, prepare_config))
    }

    pub fn prepare_provider(
        &self,
        kind: AgentProviderKind,
        config: &Config,
        binder: &mut ProviderBinder,
    ) -> TalosResult<ProviderRuntime> {
        self.install_host_hooks(kind, binder);
        if kind == AgentProviderKind::Kernel {
            let mut kernel = config.agent.kernel.clone();
            kernel.tools.sandbox_policy.user_permission_mode =
                config.agent.default_kernel_permission_mode(&kernel).clone();
            validate_output_log_policy(config, &kernel)?;
            let provider =
                self.build_kernel_provider(None, "Talos".into(), String::new(), kernel)?;
            let prepare_config: Arc<ProviderOnlyConfigPrepare> = Arc::new({
                let provider = provider.clone();
                move |config: &Config| {
                    let mut kernel = config.agent.kernel.clone();
                    kernel.tools.sandbox_policy.user_permission_mode =
                        config.agent.default_kernel_permission_mode(&kernel).clone();
                    validate_output_log_policy(config, &kernel)?;
                    let provider = provider.clone();
                    Ok(ConfigReloadPlan::new(move || {
                        provider.reload_kernel_config(kernel);
                    }))
                }
            });
            binder.bind(provider);
            return Ok(ProviderRuntime::new(kind, prepare_config));
        }
        let _launch = ExternalAgentLaunchConfig::default();
        let prepare_config: Arc<ProviderOnlyConfigPrepare> =
            Arc::new(|_| Ok(ConfigReloadPlan::new(|| {})));
        if default_provider_command(kind).is_some() {
            #[cfg(any(
                feature = "acp-codex",
                feature = "acp-antigravity",
                feature = "acp-pi",
                feature = "acp-claude"
            ))]
            if let Some(provider) = self.prepare_acp(config, kind, &_launch)? {
                binder.bind(provider);
            }
        }
        Ok(ProviderRuntime::new(kind, prepare_config))
    }

    #[cfg(any(
        feature = "acp-codex",
        feature = "acp-antigravity",
        feature = "acp-pi",
        feature = "acp-claude"
    ))]
    fn prepare_acp(
        &self,
        config: &Config,
        kind: AgentProviderKind,
        launch: &ExternalAgentLaunchConfig,
    ) -> TalosResult<Option<talos_agent_provider_acp::AcpProvider>> {
        use talos_agent_provider_acp::{AcpProvider, AcpProviderParams};

        type Create = fn(AcpProviderParams) -> TalosResult<AcpProvider>;
        let Some(provider_id) = talos_agent_provider_acp::provider_id(kind) else {
            return Ok(None);
        };
        let create: Create = match kind {
            #[cfg(feature = "acp-codex")]
            AgentProviderKind::Codex => talos_agent_provider_codex::create,
            #[cfg(feature = "acp-antigravity")]
            AgentProviderKind::Antigravity => talos_agent_provider_antigravity::create,
            #[cfg(feature = "acp-pi")]
            AgentProviderKind::Pi => talos_agent_provider_pi::create,
            #[cfg(feature = "acp-claude")]
            AgentProviderKind::Claude => talos_agent_provider_claude::create,
            _ => return Ok(None),
        };
        if launch
            .command
            .as_ref()
            .is_some_and(|command| command.as_os_str().is_empty())
        {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "External Agent command must not be empty when configured.",
            ));
        }
        let env = self.launch_environment(launch);
        #[cfg(feature = "acp-provisioning")]
        let env = if let Some(adapter) =
            crate::assembly::provisioning::adapter(kind).filter(|_| launch.command.is_none())
        {
            let mut env = env;
            adapter.extend_path(&config.talos_paths().talos_home, &mut env);
            env
        } else {
            env
        };
        let params = AcpProviderParams {
            host: Some(talos_agent_provider_acp::AcpHost {
                gateway: self.harness_gateway.clone(),
                skill_roots: Arc::new({
                    let plugins = self.plugin_manager.clone();
                    let current = self.config.clone();
                    move || {
                        let skills = current
                            .read()
                            .expect("Execution config lock")
                            .agent
                            .kernel
                            .skills
                            .clone();
                        plugins.skill_roots(&skills)
                    }
                }),
                git_config: Some(Arc::new({
                    let current = self.config.clone();
                    move || super::live_config::load_live_git_config(&current)
                })),
            }),
            session_artifacts: crate::SESSION_ARTIFACTS,
            provider_id: provider_id.into(),
            command: launch.command.clone().unwrap_or_default(),
            args: launch.args.clone(),
            env,
            state_root: config.talos_paths().data_dir.join("acp"),
            binding_store: Arc::new(crate::assembly::binding::SqliteAcpBindingStore(
                self.execution_store.clone(),
            )),
            file_limits: config.storage.files.limits.clone(),
            save_file: Arc::new({
                let bindings = self.resource_bindings.clone();
                move |context, file, mime| {
                    let bindings = bindings.clone();
                    let context = context.clone();
                    Box::pin(async move { bindings.save_tool_file(&context, file, mime).await })
                }
            }),
            attachment_reader: Arc::new({
                let bindings = self.resource_bindings.clone();
                move |context| Ok(bindings.file_resources(context)?.attachment_reader)
            }),
            memory_reader: self.user_workspace_memory.clone(),
        };
        let current = self.config.clone();
        let policy = move || current.read().expect("Execution config lock").agent.acp;
        create(params).map(|provider| {
            let provider = provider.with_idle_limits(config.agent.acp);
            Some(provider.with_cache_policy(policy))
        })
    }

    fn build_kernel_provider(
        &self,
        bound_agent_id: Option<String>,
        name: String,
        description: String,
        kernel: AgentKernelConfig,
    ) -> TalosResult<KernelAgentProvider> {
        let active_config = &self.config;
        let llm_provider_router = &self.llm_provider_router;
        let tool_registry = &self.tool_registry;
        let plugin_manager = &self.plugin_manager;
        let execution_store = &self.execution_store;
        let resource_bindings = &self.resource_bindings;
        let memory_service = &self.memory_service;
        let user_workspace_memory = &self.user_workspace_memory;
        let skill_roots_resolver = Arc::new(PluginSkillRootsResolver {
            gateway: self.harness_gateway.clone(),
            plugins: plugin_manager.clone(),
            config: active_config.clone(),
        });
        let session_artifact_store: Arc<
            dyn talos_agent_provider_kernel::KernelSessionArtifactStore,
        > = Arc::new(FileKernelSessionArtifactStore);
        let local_history = Arc::new(KernelExecutionHistory(ExecutionHistory(
            execution_store.clone(),
        )));
        let provider = KernelAgentProvider::new(KernelAgentProviderParams {
            bound_agent_id,
            name,
            description,
            llm_provider_router: llm_provider_router.clone(),
            tool_registry: tool_registry.clone(),
            kernel_config: kernel,
            skill_roots_resolver,
            session_artifact_store,
            session_history_reader: local_history.clone(),
            memory_progress_store: local_history.clone(),
            dream_memory_store: Arc::new(memory_service.clone()),
            user_workspace_memory_reader: user_workspace_memory.clone(),
            attachment_reader: self.attachment_reader.clone(),
            rich_input: vec![
                AgentUserContentKind::SkillSelection,
                AgentUserContentKind::File,
            ],
        })?
        .with_resource_resolver(kernel_resource_resolver(
            resource_bindings.clone(),
            local_history,
            tool_registry.clone(),
        ))
        .with_memory_model(Arc::new({
            let config = active_config.clone();
            let router = llm_provider_router.clone();
            move |messages| {
                let config = config.clone();
                let router = router.clone();
                Box::pin(async move { builtin_model::chat(&config, &router, messages).await })
            }
        }));
        Ok(provider)
    }

    fn prepare_kernel(
        &self,
        definition: AgentDefinition,
        config: &Config,
        binder: &mut ProviderBinder,
    ) -> TalosResult<AgentRuntime> {
        let kernel = kernel_config(config, &definition)?;
        let provider = self.build_kernel_provider(
            Some(definition.id.clone()),
            definition.name.clone(),
            definition.description.clone(),
            kernel,
        )?;
        let prepare_config: Arc<ProviderConfigPrepare> = Arc::new({
            let provider = provider.clone();
            move |config: &Config, definition: &AgentDefinition| {
                let kernel = kernel_config(config, definition)?;
                let provider = provider.clone();
                Ok(ConfigReloadPlan::new(move || {
                    provider.reload_kernel_config(kernel);
                }))
            }
        });
        binder.bind(provider);
        Ok(AgentRuntime::new(definition, prepare_config))
    }
}

pub(crate) fn default_provider_command(kind: AgentProviderKind) -> Option<&'static str> {
    #[cfg(feature = "acp-provisioning")]
    if let Some(adapter) = crate::assembly::provisioning::adapter(kind) {
        return Some(adapter.command);
    }
    match kind {
        #[cfg(feature = "acp-antigravity")]
        AgentProviderKind::Antigravity => Some(talos_agent_provider_antigravity::DEFAULT_COMMAND),
        _ => None,
    }
}

impl RuntimeAgentFactory for DefinitionFactory {
    fn config(&self) -> &Arc<RwLock<Config>> {
        &self.config
    }

    fn execution_store(&self) -> &Arc<talos_store::SqliteExecutionStore> {
        &self.execution_store
    }

    fn plugin_manager(&self) -> &PluginManagerService {
        &self.plugin_manager
    }

    fn prepare(
        &self,
        definition: AgentDefinition,
        config: &Config,
        binder: &mut ProviderBinder,
    ) -> TalosResult<AgentRuntime> {
        DefinitionFactory::prepare(self, definition, config, binder)
    }

    fn prepare_provider(
        &self,
        kind: AgentProviderKind,
        config: &Config,
        binder: &mut ProviderBinder,
    ) -> TalosResult<ProviderRuntime> {
        DefinitionFactory::prepare_provider(self, kind, config, binder)
    }

    fn check_provider(
        &self,
        kind: AgentProviderKind,
        launch: Option<&ExternalAgentLaunchConfig>,
    ) -> Option<talos_types::AgentProviderUnavailableReason> {
        if kind == AgentProviderKind::Kernel {
            return None;
        }
        let override_env = launch.map(|launch| self.launch_environment(launch));
        let env = override_env.as_ref().unwrap_or(&self.provider_env);
        #[cfg(feature = "acp-provisioning")]
        if let Some(adapter) = crate::assembly::provisioning::adapter(kind) {
            let home = &self
                .config
                .read()
                .expect("Execution config lock")
                .talos_paths()
                .talos_home;
            return adapter.discover(home, env);
        }
        let Some(command) = default_provider_command(kind) else {
            return Some(talos_types::AgentProviderUnavailableReason::NotBundled);
        };
        talos_fs::find_executable_in_env(command.as_ref(), env)
            .is_none()
            .then_some(talos_types::AgentProviderUnavailableReason::MissingCli)
    }
}

fn external_config_prepare(
    provider_kind: AgentProviderKind,
    launch: ExternalAgentLaunchConfig,
) -> Arc<ProviderConfigPrepare> {
    Arc::new(move |_, definition| {
        if definition.provider_kind() != provider_kind {
            return Err(immutable_provider());
        }
        if external_launch(&definition.provider) != Some(&launch) {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Restart Talos to apply external Agent launch changes.",
            ));
        }
        Ok(ConfigReloadPlan::new(|| {}))
    })
}

fn immutable_provider() -> TalosError {
    TalosError::new(
        ErrorCode::Conflict,
        "Agent Provider binding is immutable; create a new Agent to change it.",
    )
}

fn kernel_config(config: &Config, definition: &AgentDefinition) -> TalosResult<AgentKernelConfig> {
    let AgentProviderConfig::Kernel { kernel } = &definition.provider else {
        return Err(immutable_provider());
    };
    let mut kernel = kernel.as_ref().clone();
    kernel.tools.sandbox_policy.user_permission_mode =
        config.agent.default_kernel_permission_mode(&kernel).clone();
    if definition.conversation_session_id.is_some() {
        kernel.prompt.agent_name = Some(definition.name.clone());
    }
    validate_output_log_policy(config, &kernel)?;
    Ok(kernel)
}
