//! User-defined Agents: registration, catalog, availability, and ACP bindings.
pub(crate) mod catalog;
mod conversation;
pub(crate) mod definitions;
mod facade;
mod inventory;
pub(crate) mod retired;
pub use definitions::AgentDefinitions;

#[cfg(test)]
mod catalog_tests;

use crate::config::ConfigReloadPlan;
use crate::plugins::PluginManagerService;
use agent_protocol::AgentHarness;
use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, RwLock};
use talos_agent::{
    AgentDefinition, AgentHarnessBinding, AgentHarnessServices, AgentProvider, ProviderInstanceKey,
};
use talos_config::{AgentProviderConfig, ExternalAgentLaunchConfig};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{AgentProviderKind, AgentProviderUnavailableReason as Reason};

pub type ProviderConfigPrepare =
    dyn Fn(&talos_config::Config, &AgentDefinition) -> TalosResult<ConfigReloadPlan> + Send + Sync;

pub type ProviderOnlyConfigPrepare =
    dyn Fn(&talos_config::Config) -> TalosResult<ConfigReloadPlan> + Send + Sync;

/// Binds one concrete [`AgentProvider`] into its private execution harness.
pub struct ProviderBinder {
    provider_kind: AgentProviderKind,
    bound_agent_id: Option<String>,
    execution_store: Arc<talos_store::SqliteExecutionStore>,
    services: AgentHarnessServices,
    harness: Option<Arc<dyn AgentHarness>>,
}

impl ProviderBinder {
    pub(crate) fn new(
        provider_kind: AgentProviderKind,
        bound_agent_id: Option<String>,
        execution_store: Arc<talos_store::SqliteExecutionStore>,
        services: AgentHarnessServices,
    ) -> Self {
        Self {
            provider_kind,
            bound_agent_id,
            execution_store,
            services,
            harness: None,
        }
    }

    /// Install host callbacks without giving the host access to the definition,
    /// admission gate, retirement state or the private invocation harness.
    pub fn install_host_hooks(
        &mut self,
        workspace_lock: Arc<talos_agent::AgentWorkspaceLock>,
        prepare_workspace: Arc<talos_agent::AgentWorkspacePreparation>,
        finish_turn: Arc<talos_agent::AgentTurnFinalizer>,
        kernel_observer: Option<Arc<talos_agent::LocalTerminalObserver>>,
    ) {
        self.services.workspace_lock = Some(workspace_lock);
        self.services.prepare_workspace = Some(prepare_workspace);
        self.services.finish_turn = Some(finish_turn);
        if self.provider_kind == AgentProviderKind::Kernel {
            self.services.terminal_observer = kernel_observer;
        }
    }

    /// Construct and store the private execution harness for `provider`.
    pub fn bind<P: AgentProvider>(&mut self, provider: P) {
        self.harness = Some(crate::turns::create_agent_harness(
            self.provider_kind,
            self.bound_agent_id.as_deref(),
            provider,
            self.execution_store.clone(),
            self.services.clone(),
        ));
    }

    #[cfg(test)]
    pub(crate) fn bind_harness(&mut self, harness: Arc<dyn AgentHarness>) {
        self.harness = Some(harness);
    }

    #[cfg(test)]
    pub(crate) fn services(&self) -> &AgentHarnessServices {
        &self.services
    }

    pub(crate) fn into_harness(self) -> Option<Arc<dyn AgentHarness>> {
        self.harness
    }
}

pub trait RuntimeAgentFactory: Send + Sync {
    fn config(&self) -> &Arc<RwLock<talos_config::Config>>;
    fn execution_store(&self) -> &Arc<talos_store::SqliteExecutionStore>;
    fn plugin_manager(&self) -> &PluginManagerService;
    fn prepare(
        &self,
        definition: AgentDefinition,
        config: &talos_config::Config,
        binder: &mut ProviderBinder,
    ) -> TalosResult<AgentRuntime>;
    fn prepare_provider(
        &self,
        kind: AgentProviderKind,
        config: &talos_config::Config,
        binder: &mut ProviderBinder,
    ) -> TalosResult<ProviderRuntime>;
    fn check_provider(
        &self,
        kind: AgentProviderKind,
        launch: Option<&ExternalAgentLaunchConfig>,
    ) -> Option<Reason>;
}

#[derive(Clone)]
pub struct ProviderRuntime {
    pub kind: AgentProviderKind,
    pub(crate) harness: Option<Arc<dyn AgentHarness>>,
    pub prepare_config: Arc<ProviderOnlyConfigPrepare>,
}

impl ProviderRuntime {
    pub fn new(kind: AgentProviderKind, prepare_config: Arc<ProviderOnlyConfigPrepare>) -> Self {
        Self {
            kind,
            harness: None,
            prepare_config,
        }
    }
}

#[derive(Clone)]
pub struct AgentRuntime {
    pub agent_id: String,
    pub(crate) harness: Option<Arc<dyn AgentHarness>>,
    pub(crate) definition: Arc<RwLock<AgentDefinition>>,
    pub(crate) admission_gate: Arc<tokio::sync::RwLock<bool>>,
    pub(crate) retired: Arc<AtomicBool>,
    pub prepare_config: Arc<ProviderConfigPrepare>,
}

impl AgentRuntime {
    pub fn new(definition: AgentDefinition, prepare_config: Arc<ProviderConfigPrepare>) -> Self {
        Self {
            agent_id: definition.id.clone(),
            harness: None,
            definition: Arc::new(RwLock::new(definition)),
            admission_gate: Arc::new(tokio::sync::RwLock::new(true)),
            retired: Arc::new(AtomicBool::new(false)),
            prepare_config,
        }
    }
}

pub fn external_launch(provider: &AgentProviderConfig) -> Option<&ExternalAgentLaunchConfig> {
    match provider {
        AgentProviderConfig::Kernel { .. } => None,
        AgentProviderConfig::Codex { launch }
        | AgentProviderConfig::Antigravity { launch }
        | AgentProviderConfig::Claude { launch }
        | AgentProviderConfig::Pi { launch } => Some(launch),
    }
}

fn harness_services(
    factory: &dyn RuntimeAgentFactory,
    definition: Option<Arc<RwLock<AgentDefinition>>>,
    admission_gate: Option<Arc<tokio::sync::RwLock<bool>>>,
    retired: Option<Arc<AtomicBool>>,
) -> AgentHarnessServices {
    AgentHarnessServices {
        binding: Some(AgentHarnessBinding {
            definition,
            config: factory.config().clone(),
        }),
        execution_gate: Some(factory.plugin_manager().execution_gate()),
        admission_gate,
        retired,
        ..Default::default()
    }
}

pub(crate) fn prepare_provider_with_factory(
    factory: &dyn RuntimeAgentFactory,
    kind: AgentProviderKind,
    config: &talos_config::Config,
) -> TalosResult<ProviderRuntime> {
    let services = harness_services(factory, None, None, None);
    let mut binder = ProviderBinder::new(kind, None, factory.execution_store().clone(), services);
    let mut runtime = factory.prepare_provider(kind, config, &mut binder)?;
    runtime.harness = binder.into_harness();
    Ok(runtime)
}

pub(crate) fn prepare_agent_with_factory(
    factory: &dyn RuntimeAgentFactory,
    definition: AgentDefinition,
    config: &talos_config::Config,
) -> TalosResult<AgentRuntime> {
    let kind = definition.provider_kind();
    let id = definition.id.clone();
    let shared_definition = Arc::new(RwLock::new(definition.clone()));
    let admission_gate = Arc::new(tokio::sync::RwLock::new(true));
    let retired = Arc::new(AtomicBool::new(false));
    let services = harness_services(
        factory,
        Some(shared_definition.clone()),
        Some(admission_gate.clone()),
        Some(retired.clone()),
    );
    let mut binder =
        ProviderBinder::new(kind, Some(id), factory.execution_store().clone(), services);
    let mut runtime = factory.prepare(definition, config, &mut binder)?;
    runtime.definition = shared_definition;
    runtime.admission_gate = admission_gate;
    runtime.retired = retired;
    runtime.harness = binder.into_harness();
    Ok(runtime)
}

pub(crate) type HarnessMap = HashMap<ProviderInstanceKey, Arc<dyn AgentHarness>>;

/// Exact lookup table mapping internal [`ProviderInstanceKey`] endpoints to an immutable
/// snapshot of local harnesses.
#[derive(Clone, Default)]
pub struct InstanceHarnesses {
    harnesses: Arc<RwLock<Arc<HarnessMap>>>,
}

impl InstanceHarnesses {
    #[cfg(any(test, feature = "test-support"))]
    pub fn new(
        entries: impl IntoIterator<Item = (ProviderInstanceKey, Arc<dyn AgentHarness>)>,
    ) -> Self {
        Self {
            harnesses: Arc::new(RwLock::new(Arc::new(entries.into_iter().collect()))),
        }
    }

    pub fn snapshot(&self) -> Arc<HarnessMap> {
        self.harnesses
            .read()
            .expect("InstanceHarnesses lock poisoned")
            .clone()
    }

    pub fn harness(&self, key: &ProviderInstanceKey) -> TalosResult<Arc<dyn AgentHarness>> {
        self.snapshot().get(key).cloned().ok_or_else(|| match key {
            ProviderInstanceKey::Shared(provider) => TalosError::new(
                ErrorCode::ProviderUnavailable,
                format!("Provider '{provider}' is unavailable on this Computer."),
            ),
            ProviderInstanceKey::Agent(agent_id) => TalosError::new(
                ErrorCode::ResourceNotFound,
                format!("Agent '{agent_id}' is not registered"),
            ),
        })
    }

    pub(crate) fn replace(
        &self,
        entries: impl IntoIterator<Item = (ProviderInstanceKey, Arc<dyn AgentHarness>)>,
    ) {
        let next = Arc::new(entries.into_iter().collect());
        let mut guard = self
            .harnesses
            .write()
            .expect("InstanceHarnesses lock poisoned");
        *guard = next;
    }

    #[cfg(test)]
    pub(crate) fn remove_if_same(
        &self,
        key: &ProviderInstanceKey,
        expected: &Arc<dyn AgentHarness>,
    ) -> bool {
        let mut guard = self
            .harnesses
            .write()
            .expect("InstanceHarnesses lock poisoned");
        let matches = guard
            .get(key)
            .is_some_and(|current| Arc::ptr_eq(current, expected));
        if matches {
            let mut next = (**guard).clone();
            next.remove(key);
            *guard = Arc::new(next);
        }
        matches
    }
}
