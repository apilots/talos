//! Composition of one callable Agent definition using the existing Worker owners.
use super::runtime::WorkerSkillRootsResolver;
use crate::manager::plugins::PluginManagerService;
use crate::workspace::{MemoryService, UserWorkspaceMemoryService};
use std::sync::{Arc, RwLock};
use talos_agent::{create_agent_harness, AgentUserContentKind, AttachmentReader};
use talos_agent_provider_kernel::{
    FileKernelSessionArtifactStore, KernelAgentProvider, KernelAgentProviderParams,
};
use talos_config::{AgentKernelConfig, AgentProviderConfig, Config};
use talos_error::TalosResult;
use talos_llm_provider::LlmProviderRouter;
use talos_tools::ToolRegistry;

#[derive(Clone)]
pub(crate) struct DefinitionFactory {
    pub config: Arc<RwLock<Config>>,
    pub llm_provider_router: Arc<dyn LlmProviderRouter>,
    pub tool_registry: Arc<ToolRegistry>,
    pub plugin_manager: PluginManagerService,
    pub execution_store: Arc<talos_store::execution::WorkerExecutionStore>,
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
        let active_config = &self.config;
        let llm_provider_router = &self.llm_provider_router;
        let tool_registry = &self.tool_registry;
        let plugin_manager = &self.plugin_manager;
        let execution_store = &self.execution_store;
        let resource_bindings = &self.resource_bindings;
        let memory_service = &self.memory_service;
        let user_workspace_memory = &self.user_workspace_memory;
        let worktrees = &self.worktrees;
        let browser = &self.browser;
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
        let agent_id = definition.id.clone();
        let definition = Arc::new(RwLock::new(definition));
        let admission_gate = Arc::new(tokio::sync::RwLock::new(true));
        let title_requests = Arc::new(agent_protocol::NodeAdmissionGates::default());
        let harness = create_agent_harness(
            agent_id.clone(),
            provider.clone(),
            execution_store.clone(),
            talos_agent::AgentHarnessServices {
                binding: Some(talos_agent::AgentHarnessBinding {
                    definition: definition.clone(),
                    config: active_config.clone(),
                }),
                execution_gate: Some(plugin_manager.execution_gate()),
                admission_gate: Some(admission_gate.clone()),
                workspace_lock: Some(Arc::new({
                    let worktrees = worktrees.clone();
                    move || {
                        let worktrees = worktrees.clone();
                        Box::pin(async move { worktrees.execution_guard().await })
                    }
                })),
                prepare_workspace: Some(Arc::new({
                    let worktrees = worktrees.clone();
                    move |context| {
                        let worktrees = worktrees.clone();
                        Box::pin(async move { worktrees.prepare_admission(&context).await })
                    }
                })),
                finish_turn: Some(Arc::new({
                    let browser = browser.clone();
                    move |identity| browser.finish_turn(&identity.session_id, &identity.turn_id)
                })),
                terminal_observer: Some(Arc::new({
                    let reflection = crate::memory_reflection::UserWorkspaceMemoryReflection {
                        config: active_config.clone(),
                        provider: llm_provider_router.clone(),
                        history: execution_store.clone(),
                        memory: user_workspace_memory.clone(),
                    };
                    move |context, event| {
                        let reflection = reflection.clone();
                        Box::pin(async move { reflection.reflect(&context, &event).await })
                    }
                })),
                generate_title: Some(Arc::new({
                    let config = active_config.clone();
                    let router = llm_provider_router.clone();
                    let history = execution_store.clone();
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
                })),
                workspace_memory_reader: Some(user_workspace_memory.clone()),
                workspace_memory_writer: Some(user_workspace_memory.clone()),
            },
        );
        Ok(crate::definitions::AgentRuntime {
            agent_id,
            harness,
            definition,
            admission_gate,
            prepare_config: Arc::new({
                let provider = provider.clone();
                move |config, definition| {
                    let kernel = kernel_config(config, definition)?;
                    let provider = provider.clone();
                    Ok(crate::config::ConfigReloadPlan::new(move || {
                        provider.reload_kernel_config(kernel);
                    }))
                }
            }),
        })
    }
}

fn kernel_config(
    config: &Config,
    definition: &talos_agent::AgentDefinition,
) -> TalosResult<AgentKernelConfig> {
    let AgentProviderConfig::Kernel { mut kernel } = definition.provider.clone();
    if definition.conversation_session_id.is_some() {
        kernel.prompt.agent_name = Some(definition.name.clone());
        kernel.prompt.agent_instructions = definition.instructions.clone();
    }
    crate::output_logs::validate_policy(config, &kernel)?;
    Ok(kernel)
}
