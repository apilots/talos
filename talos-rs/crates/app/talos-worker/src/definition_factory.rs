//! Composition of one callable Agent definition using the existing Worker owners.
use super::runtime::WorkerSkillRootsResolver;
use std::sync::{Arc, RwLock};
use talos_agent::{create_agent_harness, AgentUserContentKind, AttachmentReader};
use talos_agent_provider_kernel::{
    FileKernelSessionArtifactStore, KernelAgentProvider, KernelAgentProviderParams,
};
use talos_config::{AgentProviderConfig, Config};
use talos_error::TalosResult;
use talos_llm_provider::LlmProviderRouter;
use talos_service::{MemoryService, PluginManagerService, UserWorkspaceMemoryService};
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
    pub worktrees: Arc<talos_service::WorkerWorktreeService>,
    pub browser: Arc<talos_browser::BrowserRuntime>,
}
impl DefinitionFactory {
    /// Advertise only Providers constructed by this Worker's composition branches.
    pub fn providers(&self) -> talos_types::AgentProviderCatalog {
        talos_types::AgentProviderCatalog {
            data: vec![talos_types::AgentProviderInfo {
                kind: talos_types::AgentProviderKind::Kernel,
                name: "Talos Kernel".into(),
                available: true,
            }],
        }
    }

    pub fn prepare(
        &self,
        definition: &talos_agent::AgentDefinition,
    ) -> TalosResult<Arc<crate::harness::WorkerHarness>> {
        let config = self.config.read().expect("Worker config lock").clone();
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
        let provider = match definition.provider.clone() {
            AgentProviderConfig::Kernel { mut kernel } => {
                if definition.conversation_session_id.is_some() {
                    kernel.prompt.agent_name = Some(definition.name.clone());
                    kernel.prompt.agent_instructions = definition.instructions.clone();
                }
                crate::output_logs::validate_policy(&config, &kernel)?;
                KernelAgentProvider::new(KernelAgentProviderParams {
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
            }
        };
        let admission_gate = Arc::new(tokio::sync::RwLock::new(true));
        let harness = Arc::new(crate::harness::WorkerHarness {
            provider: provider.clone(),
            execution: Arc::new(
                talos_agent::LocalExecutionHarness::new(
                    create_agent_harness(
                        definition.id.clone(),
                        provider.clone(),
                        execution_store.clone(),
                    ),
                    execution_store.clone(),
                )
                .with_terminal_observer({
                    let reflection = crate::memory_reflection::UserWorkspaceMemoryReflection {
                        config: active_config.clone(),
                        provider: llm_provider_router.clone(),
                        history: execution_store.clone(),
                        memory: user_workspace_memory.clone(),
                    };
                    Arc::new(move |context, event| {
                        let reflection = reflection.clone();
                        Box::pin(async move { reflection.reflect(&context, &event).await })
                    })
                }),
            ),
            model_router: llm_provider_router.clone(),
            history: execution_store.clone(),
            worktrees: worktrees.clone(),
            title_requests: Default::default(),
            workspace_memory: user_workspace_memory.clone(),
            execution_gate: plugin_manager.execution_gate(),
            admission_gate: admission_gate.clone(),
            browser: browser.clone(),
            config: active_config.clone(),
        });
        Ok(harness)
    }
}
