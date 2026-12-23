//! Atomic node-local configuration preparation and publication.
use std::sync::{Arc, RwLock};
use talos_config::{Config, ConfigStore, YamlConfigStore};
use talos_llm_provider::ReloadableLlmProviderRouter;
mod service;
mod types;
use crate::manager::plugins::{McpCredentialStore, PluginManagerService};
pub use service::ConfigService;
pub use types::{ConfigReloadHook, ConfigReloadPlan, ConfigReloadTrigger};

pub(crate) fn service(
    active: Arc<RwLock<Config>>,
    router: Arc<ReloadableLlmProviderRouter>,
    plugins: PluginManagerService,
    mcp: Arc<talos_mcp::TalosMcpRuntime>,
    credentials: McpCredentialStore,
    agents: crate::manager::definitions::AgentDefinitions,
    output_logs_changed: talos_guard_task::GuardTaskHandle,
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
        crate::workspace::MemoryService::validate_config(&candidate)?;
        let agent_plan = agents.prepare_config(candidate.clone())?;
        crate::runtime::create_llm_provider(&candidate)?;
        let update = crate::runtime::mcp::prepare(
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
            if let Err(error) = output_logs_changed.set_interval(interval) {
                talos_logging::report_error(&error);
            }
            output_logs_changed.wake();
        }))
    });
    ConfigService::new(store, gate, hook)
}
