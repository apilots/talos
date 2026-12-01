//! Atomic node-local configuration preparation and publication.
use std::sync::{Arc, RwLock};
use talos_config::{Config, ConfigStore, YamlConfigStore};
use talos_error::{ErrorCode, TalosError};
use talos_llm_provider::ReloadableLlmProviderRouter;
use talos_service::{
    ConfigReloadHook, ConfigReloadPlan, ConfigReloadTrigger, ConfigService, McpCredentialStore,
    PluginManagerService,
};

pub(crate) fn service(
    active: Arc<RwLock<Config>>,
    router: Arc<ReloadableLlmProviderRouter>,
    plugins: PluginManagerService,
    mcp: Arc<talos_mcp::TalosMcpRuntime>,
    credentials: McpCredentialStore,
    providers: Vec<(String, talos_agent_provider_kernel::KernelAgentProvider)>,
    output_logs_changed: talos_guard_task::GuardTaskHandle,
) -> ConfigService {
    let initial = active.read().expect("Worker config lock poisoned").clone();
    let store: Arc<dyn ConfigStore> = Arc::new(YamlConfigStore::with_env_path(
        initial.source_path(),
        initial.talos_paths().env_file,
    ));
    let gate = plugins.execution_gate();
    let hook: ConfigReloadHook = Arc::new(move |trigger| {
        let publication = plugins.try_begin_publication()?;
        let current = active.read().expect("Worker config lock poisoned").clone();
        let mut candidate = current.reload()?;
        match trigger {
            ConfigReloadTrigger::Llm(value) => {
                let mut value = *value;
                talos_config::resolve_llm_update_for_runtime(&current.llm, &mut value);
                candidate.llm = value;
            }
            ConfigReloadTrigger::WebSearch(value) => {
                let mut value = *value;
                talos_config::resolve_web_search_update_for_runtime(
                    &current.agent.kernel.tools.web_search,
                    &mut value,
                );
                candidate.agent.kernel.tools.web_search = value;
            }
            ConfigReloadTrigger::Explicit => {}
        }
        candidate.validate_runtime()?;
        talos_service::MemoryService::validate_config(&candidate)?;
        let definitions = talos_agent::AgentDefinitionLoader::load(&candidate.agent)?;
        let enabled = definitions
            .into_iter()
            .filter(|definition| definition.enabled)
            .collect::<Vec<_>>();
        let previous = talos_agent::AgentDefinitionLoader::load(&current.agent)?
            .into_iter()
            .filter(|definition| definition.enabled)
            .map(|definition| (definition.id, std::mem::discriminant(&definition.provider)))
            .collect::<std::collections::HashMap<_, _>>();
        if enabled.len() != previous.len()
            || enabled.iter().any(|definition| {
                previous.get(&definition.id) != Some(&std::mem::discriminant(&definition.provider))
            })
        {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Agent deployment changes require restarting the Worker",
            ));
        }
        let mut kernel_updates = Vec::new();
        for definition in enabled {
            if let talos_config::AgentProviderConfig::Kernel { kernel } = definition.provider {
                let provider = providers
                    .iter()
                    .find(|(id, _)| id == &definition.id)
                    .expect("validated deployment")
                    .1
                    .clone();
                crate::output_logs::validate_policy(&candidate, &kernel)?;
                kernel_updates.push((provider, *kernel));
            }
        }
        crate::create_llm_provider(&candidate)?;
        let update = crate::prepare_mcp(
            &mcp,
            &candidate.agent.kernel,
            plugins.mcp_servers()?.servers,
            &credentials,
        )?;
        let config = active.clone();
        let router = router.clone();
        let plugins = plugins.clone();
        let output_logs_changed = output_logs_changed.clone();
        Ok(ConfigReloadPlan::new(move || {
            let _publication = publication;
            let interval = std::time::Duration::from_secs(
                candidate
                    .agent
                    .kernel
                    .tools
                    .bash
                    .output_log
                    .cleanup_interval_secs,
            );
            *config.write().expect("Worker config lock poisoned") = candidate;
            router.reload();
            for (provider, kernel) in kernel_updates {
                provider.reload_kernel_config(kernel);
            }
            update.publish();
            plugins.recover_credentials();
            if let Err(error) = output_logs_changed.set_interval(interval) {
                talos_logging::report_error(&error);
            }
            output_logs_changed.wake();
        }))
    });
    ConfigService::new(store, gate, hook)
}
