//! Atomic node-local configuration preparation and publication.
use std::sync::{Arc, OnceLock, RwLock};
use talos_config::{Config, ConfigStore, YamlConfigStore};
use talos_llm_provider::ReloadableLlmProviderRouter;
use talos_service::agents::AgentDefinitions;
use talos_service::config::{
    ConfigReloadHook, ConfigReloadPlan, ConfigReloadTrigger, ConfigService,
};
use talos_service::plugins::{prepare_mcp, McpCredentialStore, PluginManagerService};
use talos_service::workspace::MemoryService;

use super::LlmProviderFactory;

#[allow(clippy::too_many_arguments)]
pub(crate) fn config_service(
    active: Arc<RwLock<Config>>,
    router: Arc<ReloadableLlmProviderRouter>,
    plugins: PluginManagerService,
    mcp: Arc<talos_mcp::TalosMcpRuntime>,
    credentials: McpCredentialStore,
    agents: AgentDefinitions,
    output_logs_changed: Arc<OnceLock<talos_guard_task::GuardTaskHandle>>,
    create_llm_provider: LlmProviderFactory,
) -> ConfigService {
    let initial = active
        .read()
        .expect("Execution config lock poisoned")
        .clone();
    let store: Arc<dyn ConfigStore> = Arc::new(YamlConfigStore::with_env_path(
        initial.source_path(),
        initial.talos_paths().env_file,
    ));
    let gate = plugins.execution_gate();
    let hook: ConfigReloadHook = Arc::new(move |trigger| {
        let publication = plugins.try_begin_publication()?;
        let current = active
            .read()
            .expect("Execution config lock poisoned")
            .clone();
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
            ConfigReloadTrigger::AgentProviders(providers) => {
                candidate.agent.providers = providers;
            }
            ConfigReloadTrigger::Explicit => {}
        }
        candidate.validate_runtime()?;
        MemoryService::validate_config(&candidate)?;
        let agent_plan = agents.prepare_config(candidate.clone())?;
        (create_llm_provider)(&candidate)?;
        let update = prepare_mcp(
            &mcp,
            &candidate.agent.kernel,
            plugins.mcp_servers()?.servers,
            &credentials,
        )?;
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
            agent_plan.publish();
            router.reload();
            update.publish();
            plugins.recover_credentials();
            if let Some(handle) = output_logs_changed.get() {
                if let Err(error) = handle.set_interval(interval) {
                    talos_logging::report_error(&error);
                }
                handle.wake();
            }
        }))
    });
    ConfigService::new(store, gate, hook)
}
