//! Composition of one callable Agent definition using the existing execution owners.
use crate::computer::runtime::PluginSkillRootsResolver;
use crate::plugins::PluginManagerService;
use crate::turns::create_agent_harness;
use crate::workspace::{MemoryService, UserWorkspaceMemoryService};
use agent_protocol::AttachmentReader;
use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};
use talos_agent::{AgentDefinition, AgentProvider, AgentUserContentKind, ProviderInstanceKey};
use talos_agent_provider_kernel::{
    FileKernelSessionArtifactStore, KernelAgentProvider, KernelAgentProviderParams,
};
use talos_config::{AgentKernelConfig, AgentProviderConfig, Config, ExternalAgentLaunchConfig};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_llm_provider::LlmProviderRouter;
use talos_tools::ToolRegistry;
use talos_types::AgentProviderKind;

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
    pub provider_env: BTreeMap<String, String>,
    pub config: Arc<RwLock<Config>>,
    pub llm_provider_router: Arc<dyn LlmProviderRouter>,
    pub tool_registry: Arc<ToolRegistry>,
    pub plugin_manager: PluginManagerService,
    pub execution_store: Arc<talos_store::SqliteExecutionStore>,
    pub resource_bindings: crate::turns::resources::ResourceBindings,
    pub memory_service: MemoryService,
    pub user_workspace_memory: Arc<UserWorkspaceMemoryService>,
    pub attachment_reader: Arc<dyn AttachmentReader>,
    pub worktrees: Arc<crate::workspace::WorktreeService>,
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
        env
    }

    pub fn prepare(
        &self,
        definition: talos_agent::AgentDefinition,
        config: &Config,
    ) -> TalosResult<crate::agents::definitions::AgentRuntime> {
        let Some(launch) = crate::agents::definitions::external_launch(&definition.provider) else {
            return self.prepare_kernel(definition, config);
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
            let generate_title = match kind {
                #[cfg(feature = "acp-pi")]
                AgentProviderKind::Pi => {
                    crate::sessions::title::from_user_input(self.execution_store.clone())
                }
                _ => provider.title_generator(),
            };
            return Ok(self.assemble(definition, provider, prepare_config, generate_title));
        }

        // Keep definitions for omitted Providers manageable without a callable route.
        Ok(crate::agents::definitions::AgentRuntime {
            agent_id: definition.id.clone(),
            harness: None,
            definition: Arc::new(RwLock::new(definition)),
            admission_gate: Arc::new(tokio::sync::RwLock::new(true)),
            retired: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            prepare_config,
        })
    }

    pub fn prepare_provider(
        &self,
        kind: AgentProviderKind,
        config: &Config,
    ) -> TalosResult<crate::agents::definitions::ProviderRuntime> {
        let key = ProviderInstanceKey::Shared(kind);
        if kind == AgentProviderKind::Kernel {
            let mut kernel = config.agent.kernel.clone();
            kernel.tools.sandbox_policy.user_permission_mode =
                config.agent.default_kernel_permission_mode(&kernel).clone();
            crate::workspace::output_logs::validate_policy(config, &kernel)?;
            let (provider, generate_title) =
                self.build_kernel_provider(key.clone(), "Talos".into(), String::new(), kernel)?;
            let prepare_config: Arc<crate::agents::definitions::ProviderOnlyConfigPrepare> =
                Arc::new({
                    let provider = provider.clone();
                    move |config: &Config| {
                        let mut kernel = config.agent.kernel.clone();
                        kernel.tools.sandbox_policy.user_permission_mode =
                            config.agent.default_kernel_permission_mode(&kernel).clone();
                        crate::workspace::output_logs::validate_policy(config, &kernel)?;
                        let provider = provider.clone();
                        Ok(crate::config::ConfigReloadPlan::new(move || {
                            provider.reload_kernel_config(kernel);
                        }))
                    }
                });
            let harness =
                self.assemble_harness(key, kind, None, None, None, provider, generate_title);
            return Ok(crate::agents::definitions::ProviderRuntime {
                kind,
                harness: Some(harness),
                prepare_config,
            });
        }
        let _launch = ExternalAgentLaunchConfig::default();
        let prepare_config: Arc<crate::agents::definitions::ProviderOnlyConfigPrepare> =
            Arc::new(|_| Ok(crate::config::ConfigReloadPlan::new(|| {})));
        if default_provider_command(kind).is_some() {
            #[cfg(any(
                feature = "acp-codex",
                feature = "acp-antigravity",
                feature = "acp-pi",
                feature = "acp-claude"
            ))]
            if let Some(provider) = self.prepare_acp(config, kind, &_launch)? {
                let generate_title = match kind {
                    #[cfg(feature = "acp-pi")]
                    AgentProviderKind::Pi => {
                        crate::sessions::title::from_user_input(self.execution_store.clone())
                    }
                    _ => provider.title_generator(),
                };
                let harness =
                    self.assemble_harness(key, kind, None, None, None, provider, generate_title);
                return Ok(crate::agents::definitions::ProviderRuntime {
                    kind,
                    harness: Some(harness),
                    prepare_config,
                });
            }
        }
        Ok(crate::agents::definitions::ProviderRuntime {
            kind,
            harness: None,
            prepare_config,
        })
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
            crate::agents::provisioning::adapter(kind).filter(|_| launch.command.is_none())
        {
            let mut env = env;
            adapter.extend_path(&config.talos_paths().talos_home, &mut env);
            env
        } else {
            env
        };
        let params = AcpProviderParams {
            provider_id: provider_id.into(),
            command: launch.command.clone().unwrap_or_default(),
            args: launch.args.clone(),
            env,
            state_root: config.talos_paths().data_dir.join("acp"),
            binding_store: Arc::new(crate::agents::binding::SqliteAcpBindingStore(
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
        create(params).map(Some)
    }

    fn build_kernel_provider(
        &self,
        key: ProviderInstanceKey,
        name: String,
        description: String,
        kernel: AgentKernelConfig,
    ) -> TalosResult<(KernelAgentProvider, Arc<talos_agent::AgentTitleGenerator>)> {
        let active_config = &self.config;
        let llm_provider_router = &self.llm_provider_router;
        let tool_registry = &self.tool_registry;
        let plugin_manager = &self.plugin_manager;
        let execution_store = &self.execution_store;
        let resource_bindings = &self.resource_bindings;
        let memory_service = &self.memory_service;
        let user_workspace_memory = &self.user_workspace_memory;
        let skill_roots_resolver = Arc::new(PluginSkillRootsResolver {
            plugins: plugin_manager.clone(),
        });
        let session_artifact_store: Arc<
            dyn talos_agent_provider_kernel::KernelSessionArtifactStore,
        > = Arc::new(FileKernelSessionArtifactStore);
        let local_history = Arc::new(crate::turns::history::ExecutionHistory(
            execution_store.clone(),
        ));
        let provider = KernelAgentProvider::new(KernelAgentProviderParams {
            key,
            name,
            description,
            llm_provider_router: llm_provider_router.clone(),
            tool_registry: tool_registry.clone(),
            kernel_config: kernel,
            skill_roots_resolver,
            session_artifact_store,
            session_history_reader: local_history.clone(),
            memory_progress_store: local_history,
            dream_memory_store: Arc::new(memory_service.clone()),
            user_workspace_memory_reader: user_workspace_memory.clone(),
            attachment_reader: self.attachment_reader.clone(),
            rich_input: vec![
                AgentUserContentKind::SkillSelection,
                AgentUserContentKind::File,
            ],
        })?
        .with_resource_resolver(resource_bindings.resolver(tool_registry.clone()))
        .with_memory_model(Arc::new({
            let config = active_config.clone();
            let router = llm_provider_router.clone();
            move |messages| {
                let config = config.clone();
                let router = router.clone();
                Box::pin(async move {
                    crate::turns::builtin_model::chat(&config, &router, messages).await
                })
            }
        }));
        let generate_title = Arc::new({
            let config = self.config.clone();
            let router = self.llm_provider_router.clone();
            let history = self.execution_store.clone();
            move |params| -> talos_agent::AgentFuture<'static, _> {
                let config = config.clone();
                let router = router.clone();
                let history = history.clone();
                Box::pin(async move {
                    crate::sessions::title::generate_title(&config, &router, &history, params).await
                })
            }
        });
        Ok((provider, generate_title))
    }

    fn prepare_kernel(
        &self,
        definition: AgentDefinition,
        config: &Config,
    ) -> TalosResult<crate::agents::definitions::AgentRuntime> {
        let kernel = kernel_config(config, &definition)?;
        let (provider, generate_title) = self.build_kernel_provider(
            ProviderInstanceKey::Agent(definition.id.clone()),
            definition.name.clone(),
            definition.description.clone(),
            kernel,
        )?;
        let prepare_config = Arc::new({
            let provider = provider.clone();
            move |config: &Config, definition: &AgentDefinition| {
                let kernel = kernel_config(config, definition)?;
                let provider = provider.clone();
                Ok(crate::config::ConfigReloadPlan::new(move || {
                    provider.reload_kernel_config(kernel);
                }))
            }
        });
        Ok(self.assemble(definition, provider, prepare_config, generate_title))
    }

    fn assemble<P: AgentProvider>(
        &self,
        definition: AgentDefinition,
        provider: P,
        prepare_config: Arc<crate::agents::definitions::ProviderConfigPrepare>,
        generate_title: Arc<talos_agent::AgentTitleGenerator>,
    ) -> crate::agents::definitions::AgentRuntime {
        let agent_id = definition.id.clone();
        let provider_kind = definition.provider_kind();
        let definition = Arc::new(RwLock::new(definition));
        let admission_gate = Arc::new(tokio::sync::RwLock::new(true));
        let retired = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let harness = self.assemble_harness(
            ProviderInstanceKey::Agent(agent_id.clone()),
            provider_kind,
            Some(definition.clone()),
            Some(admission_gate.clone()),
            Some(retired.clone()),
            provider,
            generate_title,
        );
        crate::agents::definitions::AgentRuntime {
            agent_id,
            harness: Some(harness),
            definition,
            admission_gate,
            retired,
            prepare_config,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn assemble_harness<P: AgentProvider>(
        &self,
        key: ProviderInstanceKey,
        provider_kind: AgentProviderKind,
        definition: Option<Arc<RwLock<AgentDefinition>>>,
        admission_gate: Option<Arc<tokio::sync::RwLock<bool>>>,
        retired: Option<Arc<std::sync::atomic::AtomicBool>>,
        provider: P,
        generate_title: Arc<talos_agent::AgentTitleGenerator>,
    ) -> Arc<dyn agent_protocol::AgentHarness> {
        let kernel = provider_kind == AgentProviderKind::Kernel;
        let mut services = talos_agent::AgentHarnessServices {
            binding: Some(talos_agent::AgentHarnessBinding {
                definition,
                config: self.config.clone(),
            }),
            execution_gate: Some(self.plugin_manager.execution_gate()),
            admission_gate,
            retired,
            workspace_lock: Some(Arc::new({
                let worktrees = self.worktrees.clone();
                move || {
                    let worktrees = worktrees.clone();
                    Box::pin(async move { worktrees.execution_guard().await })
                }
            })),
            prepare_workspace: Some(Arc::new({
                let worktrees = self.worktrees.clone();
                move |context| {
                    let worktrees = worktrees.clone();
                    Box::pin(
                        async move { worktrees.prepare_admission(&context, provider_kind).await },
                    )
                }
            })),
            finish_turn: Some(Arc::new({
                let browser = self.browser.clone();
                move |identity| browser.finish_turn(&identity.session_id, &identity.turn_id)
            })),
            generate_title: Some(crate::sessions::title::retained(
                self.execution_store.clone(),
                generate_title,
            )),
            ..Default::default()
        };
        // Never send a native Agent's transcript to the built-in LLM.
        if kernel {
            services.terminal_observer = Some(Arc::new({
                let reflection = crate::turns::reflection::UserWorkspaceMemoryReflection {
                    config: self.config.clone(),
                    provider: self.llm_provider_router.clone(),
                    history: self.execution_store.clone(),
                    memory: self.user_workspace_memory.clone(),
                };
                move |context, event| {
                    let reflection = reflection.clone();
                    Box::pin(async move { reflection.reflect(&context, &event).await })
                }
            }));
        }
        let bound_agent_id = match &key {
            ProviderInstanceKey::Shared(_) => None,
            ProviderInstanceKey::Agent(agent_id) => Some(agent_id.as_str()),
        };
        create_agent_harness(
            provider_kind,
            bound_agent_id,
            provider,
            self.execution_store.clone(),
            services,
        )
    }
}

pub(crate) fn default_provider_command(kind: AgentProviderKind) -> Option<&'static str> {
    #[cfg(feature = "acp-provisioning")]
    if let Some(adapter) = crate::agents::provisioning::adapter(kind) {
        return Some(adapter.command);
    }
    match kind {
        #[cfg(feature = "acp-antigravity")]
        AgentProviderKind::Antigravity => Some(talos_agent_provider_antigravity::DEFAULT_COMMAND),
        _ => None,
    }
}

impl crate::agents::definitions::RuntimeAgentFactory for DefinitionFactory {
    fn config(&self) -> &Arc<RwLock<Config>> {
        &self.config
    }

    fn execution_store(&self) -> &Arc<talos_store::SqliteExecutionStore> {
        &self.execution_store
    }

    fn plugin_manager(&self) -> &PluginManagerService {
        &self.plugin_manager
    }

    fn provider_env(&self) -> &BTreeMap<String, String> {
        &self.provider_env
    }

    fn launch_environment(&self, launch: &ExternalAgentLaunchConfig) -> BTreeMap<String, String> {
        DefinitionFactory::launch_environment(self, launch)
    }

    fn prepare(
        &self,
        definition: AgentDefinition,
        config: &Config,
    ) -> TalosResult<crate::agents::definitions::AgentRuntime> {
        DefinitionFactory::prepare(self, definition, config)
    }

    fn prepare_provider(
        &self,
        kind: AgentProviderKind,
        config: &Config,
    ) -> TalosResult<crate::agents::definitions::ProviderRuntime> {
        DefinitionFactory::prepare_provider(self, kind, config)
    }

    fn check_provider(
        &self,
        kind: AgentProviderKind,
        env: &BTreeMap<String, String>,
    ) -> Option<talos_types::AgentProviderUnavailableReason> {
        if kind == AgentProviderKind::Kernel {
            return None;
        }
        #[cfg(feature = "acp-provisioning")]
        if let Some(adapter) = crate::agents::provisioning::adapter(kind) {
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

    #[cfg(feature = "acp-provisioning")]
    fn start_provisioning(&self, tasks: &talos_guard_task::GuardTasks) {
        let home = self
            .config
            .read()
            .expect("Execution config lock")
            .talos_paths()
            .talos_home
            .clone();
        crate::agents::provisioning::register(tasks, home, self.provider_env["PATH"].clone());
    }
}

fn external_config_prepare(
    provider_kind: AgentProviderKind,
    launch: ExternalAgentLaunchConfig,
) -> Arc<crate::agents::definitions::ProviderConfigPrepare> {
    Arc::new(move |_, definition| {
        if definition.provider_kind() != provider_kind {
            return Err(immutable_provider());
        }
        if crate::agents::definitions::external_launch(&definition.provider) != Some(&launch) {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Restart Talos to apply external Agent launch changes.",
            ));
        }
        Ok(crate::config::ConfigReloadPlan::new(|| {}))
    })
}

fn immutable_provider() -> TalosError {
    TalosError::new(
        ErrorCode::Conflict,
        "Agent Provider binding is immutable; create a new Agent to change it.",
    )
}

fn kernel_config(
    config: &Config,
    definition: &talos_agent::AgentDefinition,
) -> TalosResult<AgentKernelConfig> {
    let AgentProviderConfig::Kernel { kernel } = &definition.provider else {
        return Err(immutable_provider());
    };
    let mut kernel = kernel.as_ref().clone();
    kernel.tools.sandbox_policy.user_permission_mode =
        config.agent.default_kernel_permission_mode(&kernel).clone();
    if definition.conversation_session_id.is_some() {
        kernel.prompt.agent_name = Some(definition.name.clone());
    }
    crate::workspace::output_logs::validate_policy(config, &kernel)?;
    Ok(kernel)
}
