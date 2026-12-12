//! Composition of one callable Agent definition using the existing Worker owners.
use super::runtime::WorkerSkillRootsResolver;
use crate::manager::plugins::PluginManagerService;
use crate::workspace::{MemoryService, UserWorkspaceMemoryService};
use agent_protocol::AttachmentReader;
use std::sync::{Arc, RwLock};
use talos_agent::{create_agent_harness, AgentDefinition, AgentProvider, AgentUserContentKind};
use talos_agent_provider_kernel::{
    FileKernelSessionArtifactStore, KernelAgentProvider, KernelAgentProviderParams,
};
use talos_config::{AgentKernelConfig, AgentProviderConfig, Config, ExternalAgentLaunchConfig};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_llm_provider::LlmProviderRouter;
use talos_tools::ToolRegistry;

#[derive(Clone)]
pub(crate) struct DefinitionFactory {
    pub config: Arc<RwLock<Config>>,
    pub llm_provider_router: Arc<dyn LlmProviderRouter>,
    pub tool_registry: Arc<ToolRegistry>,
    pub plugin_manager: PluginManagerService,
    pub execution_store: Arc<talos_agent_store::WorkerExecutionStore>,
    pub resource_bindings: crate::resource_binding::ResourceBindings,
    pub memory_service: MemoryService,
    pub user_workspace_memory: Arc<UserWorkspaceMemoryService>,
    pub attachment_reader: Arc<dyn AttachmentReader>,
    pub worktrees: Arc<crate::workspace::WorkerWorktreeService>,
    pub browser: Arc<talos_browser::BrowserRuntime>,
}
impl DefinitionFactory {
    pub fn prepare(
        &self,
        definition: talos_agent::AgentDefinition,
        config: &Config,
    ) -> TalosResult<crate::definitions::AgentRuntime> {
        match definition.provider.clone() {
            AgentProviderConfig::Kernel { .. } => self.prepare_kernel(definition, config),
            AgentProviderConfig::Codex { launch } => {
                #[cfg(feature = "acp-codex")]
                {
                    self.prepare_acp(
                        definition,
                        config,
                        launch,
                        talos_agent_provider_codex::create,
                    )
                }
                #[cfg(not(feature = "acp-codex"))]
                {
                    Ok(self.prepare_unavailable(definition, launch))
                }
            }
            AgentProviderConfig::Antigravity { launch } => {
                #[cfg(feature = "acp-antigravity")]
                {
                    self.prepare_acp(
                        definition,
                        config,
                        launch,
                        talos_agent_provider_antigravity::create,
                    )
                }
                #[cfg(not(feature = "acp-antigravity"))]
                {
                    Ok(self.prepare_unavailable(definition, launch))
                }
            }
            AgentProviderConfig::Pi { launch } => {
                #[cfg(feature = "acp-pi")]
                {
                    self.prepare_acp(definition, config, launch, talos_agent_provider_pi::create)
                }
                #[cfg(not(feature = "acp-pi"))]
                {
                    Ok(self.prepare_unavailable(definition, launch))
                }
            }
        }
    }

    #[cfg(any(feature = "acp-codex", feature = "acp-antigravity", feature = "acp-pi"))]
    fn prepare_acp(
        &self,
        definition: AgentDefinition,
        config: &Config,
        launch: ExternalAgentLaunchConfig,
        create: fn(
            talos_agent_provider_acp::AcpProviderParams,
        ) -> TalosResult<talos_agent_provider_acp::AcpProvider>,
    ) -> TalosResult<crate::definitions::AgentRuntime> {
        let provider_kind = definition.provider_kind();
        let provider_id = match provider_kind {
            talos_types::AgentProviderKind::Codex => "codex",
            talos_types::AgentProviderKind::Antigravity => "antigravity",
            talos_types::AgentProviderKind::Pi => "pi",
            talos_types::AgentProviderKind::Kernel => return Err(immutable_provider()),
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
        let provider = create(talos_agent_provider_acp::AcpProviderParams {
            provider_id: provider_id.into(),
            command: launch.command.clone().unwrap_or_default(),
            args: launch.args.clone(),
            env: launch.env.clone(),
            state_root: config.talos_paths().data_dir.join("acp"),
            attachment_reader: Some(self.attachment_reader.clone()),
            memory_reader: self.user_workspace_memory.clone(),
        })?;
        Ok(self.assemble(
            definition,
            provider,
            external_config_prepare(provider_kind, launch),
        ))
    }

    #[cfg(not(all(feature = "acp-codex", feature = "acp-antigravity", feature = "acp-pi")))]
    fn prepare_unavailable(
        &self,
        definition: AgentDefinition,
        launch: ExternalAgentLaunchConfig,
    ) -> crate::definitions::AgentRuntime {
        let prepare_config = external_config_prepare(definition.provider_kind(), launch);
        crate::definitions::AgentRuntime {
            agent_id: definition.id.clone(),
            harness: None,
            definition: Arc::new(RwLock::new(definition)),
            admission_gate: Arc::new(tokio::sync::RwLock::new(true)),
            prepare_config,
        }
    }

    fn prepare_kernel(
        &self,
        definition: AgentDefinition,
        config: &Config,
    ) -> TalosResult<crate::definitions::AgentRuntime> {
        let active_config = &self.config;
        let llm_provider_router = &self.llm_provider_router;
        let tool_registry = &self.tool_registry;
        let plugin_manager = &self.plugin_manager;
        let execution_store = &self.execution_store;
        let resource_bindings = &self.resource_bindings;
        let memory_service = &self.memory_service;
        let user_workspace_memory = &self.user_workspace_memory;
        let skill_roots_resolver = Arc::new(WorkerSkillRootsResolver {
            plugins: plugin_manager.clone(),
        });
        let session_artifact_store: Arc<
            dyn talos_agent_provider_kernel::KernelSessionArtifactStore,
        > = Arc::new(FileKernelSessionArtifactStore);
        let local_history = Arc::new(crate::execution_history::WorkerExecutionHistory(
            execution_store.clone(),
        ));
        let kernel = kernel_config(config, &definition)?;
        let provider = KernelAgentProvider::new(KernelAgentProviderParams {
            agent_id: definition.id.clone(),
            name: definition.name.clone(),
            description: definition.description.clone(),
            llm_provider_router: llm_provider_router.clone(),
            tool_registry: tool_registry.clone(),
            kernel_config: kernel,
            skill_roots_resolver: skill_roots_resolver.clone(),
            session_artifact_store: session_artifact_store.clone(),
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
        .with_resource_resolver(resource_bindings.resolver(tool_registry.clone()))
        .with_memory_model(Arc::new({
            let config = active_config.clone();
            let router = llm_provider_router.clone();
            move |messages| {
                let config = config.clone();
                let router = router.clone();
                Box::pin(
                    async move { crate::builtin_model::chat(&config, &router, messages).await },
                )
            }
        }));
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
        Ok(self.assemble(definition, provider, prepare_config))
    }

    fn assemble<P: AgentProvider>(
        &self,
        definition: AgentDefinition,
        provider: P,
        prepare_config: Arc<crate::definitions::ProviderConfigPrepare>,
    ) -> crate::definitions::AgentRuntime {
        let agent_id = definition.id.clone();
        let kernel = definition.provider_kind() == talos_types::AgentProviderKind::Kernel;
        let definition = Arc::new(RwLock::new(definition));
        let admission_gate = Arc::new(tokio::sync::RwLock::new(true));
        let mut services = talos_agent::AgentHarnessServices {
            binding: Some(talos_agent::AgentHarnessBinding {
                definition: definition.clone(),
                config: self.config.clone(),
            }),
            execution_gate: Some(self.plugin_manager.execution_gate()),
            admission_gate: Some(admission_gate.clone()),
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
                    Box::pin(async move { worktrees.prepare_admission(&context).await })
                }
            })),
            finish_turn: Some(Arc::new({
                let browser = self.browser.clone();
                move |identity| browser.finish_turn(&identity.session_id, &identity.turn_id)
            })),
            workspace_memory_reader: Some(self.user_workspace_memory.clone()),
            workspace_memory_writer: Some(self.user_workspace_memory.clone()),
            ..Default::default()
        };
        // Never send a native Agent's transcript to the Worker's built-in LLM.
        if kernel {
            services.terminal_observer = Some(Arc::new({
                let reflection = crate::memory_reflection::UserWorkspaceMemoryReflection {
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
            let title_requests = Arc::new(agent_protocol::NodeAdmissionGates::default());
            services.generate_title = Some(Arc::new({
                let config = self.config.clone();
                let router = self.llm_provider_router.clone();
                let history = self.execution_store.clone();
                move |params| {
                    let config = config.clone();
                    let router = router.clone();
                    let history = history.clone();
                    let requests = title_requests.clone();
                    Box::pin(async move {
                        crate::session_title::generate_title(
                            &config, &router, &history, &requests, params,
                        )
                        .await
                    })
                }
            }));
        }
        let harness = create_agent_harness(
            agent_id.clone(),
            provider,
            self.execution_store.clone(),
            services,
        );
        crate::definitions::AgentRuntime {
            agent_id,
            harness: Some(harness),
            definition,
            admission_gate,
            prepare_config,
        }
    }
}

fn external_config_prepare(
    provider_kind: talos_types::AgentProviderKind,
    launch: ExternalAgentLaunchConfig,
) -> Arc<crate::definitions::ProviderConfigPrepare> {
    Arc::new(move |_, definition| {
        if definition.provider_kind() != provider_kind {
            return Err(immutable_provider());
        }
        let next = match &definition.provider {
            AgentProviderConfig::Codex { launch }
            | AgentProviderConfig::Antigravity { launch }
            | AgentProviderConfig::Pi { launch } => launch,
            AgentProviderConfig::Kernel { .. } => return Err(immutable_provider()),
        };
        if next != &launch {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Restart the Worker to apply external Agent launch changes.",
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
    let AgentProviderConfig::Kernel { mut kernel } = definition.provider.clone() else {
        return Err(immutable_provider());
    };
    if definition.conversation_session_id.is_some() {
        kernel.prompt.agent_name = Some(definition.name.clone());
    }
    crate::output_logs::validate_policy(config, &kernel)?;
    Ok(*kernel)
}
