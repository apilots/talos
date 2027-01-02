//! Durable Agent definitions and publication through existing execution owners.
use super::{
    external_launch, prepare_agent_with_factory, prepare_provider_with_factory, AgentRuntime,
    ProviderRuntime, RuntimeAgentFactory,
};
use crate::config::ConfigReloadPlan;
use agent_protocol::*;
use std::sync::atomic::Ordering;
use std::sync::{Arc, RwLock};
use talos_agent::{AgentDefinition, ProviderInstanceKey};
use talos_config::AgentProviderConfig;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{
    AgentDefinitionInfo, AgentProviderKind, AgentProviderUnavailableReason as Reason,
};

#[derive(Clone)]
pub struct AgentDefinitions {
    pub(crate) factory: Arc<dyn RuntimeAgentFactory>,
    providers: Arc<RwLock<Vec<ProviderRuntime>>>,
    definitions: Arc<RwLock<Vec<AgentRuntime>>>,
    target_harnesses: crate::agents::InstanceHarnesses,
    retired: crate::agents::retired::RetiredHarnesses,
    prewarm_intent: Arc<tokio::sync::Mutex<()>>,
    pub(super) catalog_prefetch: Arc<std::sync::OnceLock<super::catalog_prefetch::Prefetch>>,
}

impl AgentRuntime {
    fn info(&self, agents: &AgentDefinitions) -> AgentDefinitionInfo {
        let definition = self.definition.read().expect("Execution definition lock");
        definition.info(self.available_harness(agents, &definition).is_some())
    }

    fn available_harness(
        &self,
        agents: &AgentDefinitions,
        definition: &AgentDefinition,
    ) -> Option<&Arc<dyn AgentHarness>> {
        self.harness.as_ref().filter(|_| {
            let Some(launch) = external_launch(&definition.provider) else {
                return true;
            };
            launch.command.is_some()
                || agents
                    .factory
                    .check_provider(definition.provider_kind(), Some(launch))
                    .is_none()
        })
    }
}

impl AgentDefinitions {
    pub async fn open(
        factory: Arc<dyn RuntimeAgentFactory>,
        target_harnesses: crate::agents::InstanceHarnesses,
    ) -> TalosResult<Self> {
        let entries = factory.execution_store().agent_definitions().await?;
        let bindings = {
            let config = factory.config().read().expect("Execution config lock");
            entries
                .into_iter()
                .map(|(params, session)| changes::binding(params, session, &config))
                .collect::<TalosResult<Vec<_>>>()?
        };
        Self::with_bindings(factory, target_harnesses, bindings)
    }

    pub fn with_bindings(
        factory: Arc<dyn RuntimeAgentFactory>,
        target_harnesses: crate::agents::InstanceHarnesses,
        bindings: Vec<AgentDefinition>,
    ) -> TalosResult<Self> {
        let config = factory
            .config()
            .read()
            .expect("Execution config lock")
            .clone();
        let providers = AgentProviderKind::ALL
            .into_iter()
            .map(|kind| prepare_provider_with_factory(factory.as_ref(), kind, &config))
            .collect::<TalosResult<Vec<_>>>()?;
        let definitions = bindings
            .into_iter()
            .map(|definition| prepare_agent_with_factory(factory.as_ref(), definition, &config))
            .collect::<TalosResult<Vec<_>>>()?;
        target_harnesses.replace(routes(&providers, &definitions));
        Ok(Self {
            factory,
            providers: Arc::new(RwLock::new(providers)),
            definitions: Arc::new(RwLock::new(definitions)),
            target_harnesses,
            retired: crate::agents::retired::RetiredHarnesses::default(),
            prewarm_intent: Arc::default(),
            catalog_prefetch: Arc::default(),
        })
    }

    pub fn harnesses(&self) -> Vec<(ProviderInstanceKey, Arc<dyn AgentHarness>)> {
        routes(
            &self.providers.read().expect("Execution providers lock"),
            &self.definitions.read().expect("Execution definitions lock"),
        )
    }

    pub fn target_harnesses(&self) -> &crate::agents::InstanceHarnesses {
        &self.target_harnesses
    }

    pub(super) async fn list(&self) -> Vec<AgentDefinitionInfo> {
        let _publication = self.begin_change().await;
        let runtimes = self
            .definitions
            .read()
            .expect("Execution definitions lock")
            .clone();
        runtimes.iter().map(|runtime| runtime.info(self)).collect()
    }

    fn runtime(&self, id: &str) -> Option<AgentRuntime> {
        self.definitions
            .read()
            .expect("Execution definitions lock")
            .iter()
            .find(|runtime| runtime.agent_id == id)
            .cloned()
    }

    pub(crate) fn workspace(
        &self,
        context: &EnvironmentContext,
        key: &ProviderInstanceKey,
    ) -> TalosResult<talos_config::EffectiveWorkspace> {
        let config = self.factory.config().read().expect("Execution config lock");
        let workspace_id = context
            .workspace_id
            .as_deref()
            .unwrap_or(config.default_workspace_id());
        match key {
            ProviderInstanceKey::Shared(_) => {
                config.resolve_workspace(workspace_id, &context.user_id)
            }
            ProviderInstanceKey::Agent(agent_id) => {
                self.runtime(agent_id).ok_or_else(not_found)?;
                config.resolve_agent_workspace(workspace_id, &context.user_id, agent_id)
            }
        }
    }

    async fn discard_shared_prewarms(
        &self,
        workspace: &talos_config::EffectiveWorkspace,
        except: Option<AgentProviderKind>,
    ) {
        for other in AgentProviderKind::ALL {
            if Some(other) != except {
                if let Ok(other_harness) = self
                    .target_harnesses
                    .harness(&ProviderInstanceKey::Shared(other))
                {
                    other_harness
                        .discard_prewarm_standard_session(workspace.clone())
                        .await;
                }
            }
        }
    }

    /// Discover a Provider's model catalog using the ordinary `Provider` harness.
    pub(crate) async fn provider_models(
        &self,
        context: &EnvironmentContext,
        kind: AgentProviderKind,
        refresh: bool,
        prewarm: Option<talos_types::ModelPrewarmIntent>,
    ) -> TalosResult<talos_types::ModelListResponse> {
        let config = self
            .factory
            .config()
            .read()
            .expect("Execution config lock")
            .clone();
        let workspace = config.resolve_workspace(
            context
                .workspace_id
                .as_deref()
                .unwrap_or(config.default_workspace_id()),
            &context.user_id,
        )?;
        let key = ProviderInstanceKey::Shared(kind);
        let harness = if let Some(intent) = prewarm {
            // Order selection and discard together. No catalog I/O, native startup or
            // process reaping runs under this lock, and late catalog replies do nothing.
            let _intent = self.prewarm_intent.lock().await;
            let draft = intent == talos_types::ModelPrewarmIntent::Draft;
            self.discard_shared_prewarms(&workspace, draft.then_some(kind))
                .await;
            let harness = self.catalog_harness(&key)?;
            if draft {
                if let Err(error) = harness.prewarm_standard_session(workspace.clone()).await {
                    talos_logging::report_error(&error);
                }
            }
            harness
        } else {
            self.catalog_harness(&key)?
        };
        harness
            .model_catalog(workspace, refresh)
            .await?
            .ok_or_else(not_found)
    }

    pub(crate) fn catalog_harness(
        &self,
        key: &ProviderInstanceKey,
    ) -> TalosResult<Arc<dyn AgentHarness>> {
        match key {
            ProviderInstanceKey::Shared(provider) => {
                self.require_default_provider(*provider)?;
                self.target_harnesses.harness(key)
            }
            ProviderInstanceKey::Agent(agent_id) => {
                let runtime = self.runtime(agent_id).ok_or_else(not_found)?;
                let definition = runtime
                    .definition
                    .read()
                    .expect("Execution definition lock")
                    .clone();
                runtime
                    .available_harness(self, &definition)
                    .cloned()
                    .ok_or_else(provider_unavailable)
            }
        }
    }

    pub fn read_definition(&self, id: &str) -> TalosResult<AgentDefinitionInfo> {
        Ok(self.runtime(id).ok_or_else(not_found)?.info(self))
    }

    pub fn prepare_config(&self, candidate: talos_config::Config) -> TalosResult<ConfigReloadPlan> {
        let config = self.factory.config().clone();
        // Only Agent mutations may change membership. Global defaults can
        // reconfigure existing providers without replacing their routes.
        let runtimes = self
            .definitions
            .read()
            .expect("Execution definitions lock")
            .clone();
        let mut provider_updates = Vec::with_capacity(runtimes.len());
        for runtime in runtimes {
            let mut definition = runtime
                .definition
                .read()
                .expect("Execution definition lock")
                .clone();
            if let AgentProviderConfig::Kernel { kernel } = &mut definition.provider {
                **kernel = candidate.agent.kernel.clone();
            }
            let update = (runtime.prepare_config)(&candidate, &definition)?;
            provider_updates.push((runtime.definition, update, definition));
        }
        let provider_reloads = self
            .providers
            .read()
            .expect("Execution providers lock")
            .iter()
            .map(|runtime| (runtime.prepare_config)(&candidate))
            .collect::<TalosResult<Vec<_>>>()?;
        let manager = self.clone();
        Ok(ConfigReloadPlan::new(move || {
            let mut config = config.write().expect("Execution config lock");
            let _runtimes = manager
                .definitions
                .write()
                .expect("Execution definitions lock");
            for update in provider_reloads {
                update.publish();
            }
            for (binding, update, definition) in provider_updates {
                update.publish();
                *binding.write().expect("Execution definition lock") = definition;
            }
            *config = candidate;
        }))
    }

    pub async fn drain_retired(&self, timeout: std::time::Duration) -> TalosResult<()> {
        self.retired.drain_all(timeout).await
    }

    pub async fn stop_retired(&self, timeout: std::time::Duration) -> TalosResult<()> {
        self.retired.stop_retired(timeout).await
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn retire_for_test(&self, agent_id: Option<String>, harness: Arc<dyn AgentHarness>) {
        self.retired.retire(std::iter::once((agent_id, harness)));
    }
}

impl AgentDefinitions {
    pub fn read(
        &self,
        _context: EnvironmentContext,
        params: AgentDefinitionReadParams,
    ) -> AgentFuture<'_, TalosResult<AgentDefinitionInfo>> {
        Box::pin(async move {
            let _publication = self.factory.plugin_manager().begin_publication().await;
            self.read_definition(&params.agent_id)
        })
    }
}

mod changes;
#[cfg(any(test, feature = "test-support"))]
mod fixtures;

pub(crate) fn routes(
    providers: &[ProviderRuntime],
    runtimes: &[AgentRuntime],
) -> Vec<(ProviderInstanceKey, Arc<dyn AgentHarness>)> {
    let mut routes = Vec::new();
    for provider in providers {
        if let Some(harness) = &provider.harness {
            routes.push((ProviderInstanceKey::Shared(provider.kind), harness.clone()));
        }
    }
    routes.extend(runtimes.iter().filter_map(|runtime| {
        Some((
            ProviderInstanceKey::Agent(runtime.agent_id.clone()),
            runtime.harness.clone()?,
        ))
    }));
    routes
}

fn provider_config(kind: AgentProviderKind, config: &talos_config::Config) -> AgentProviderConfig {
    match kind {
        AgentProviderKind::Kernel => AgentProviderConfig::Kernel {
            kernel: Box::new(config.agent.kernel.clone()),
        },
        AgentProviderKind::Codex => AgentProviderConfig::Codex {
            launch: Default::default(),
        },
        AgentProviderKind::Antigravity => AgentProviderConfig::Antigravity {
            launch: Default::default(),
        },
        AgentProviderKind::Claude => AgentProviderConfig::Claude {
            launch: Default::default(),
        },
        AgentProviderKind::Pi => AgentProviderConfig::Pi {
            launch: Default::default(),
        },
    }
}

impl AgentDefinitions {
    /// Check the standard launch entrypoint without starting the adapter.
    pub(crate) fn unavailable_reason(&self, kind: AgentProviderKind) -> Option<Reason> {
        self.factory.check_provider(kind, None)
    }

    fn require_default_provider(&self, kind: AgentProviderKind) -> TalosResult<()> {
        if self.unavailable_reason(kind).is_none() {
            Ok(())
        } else {
            Err(provider_unavailable())
        }
    }
}

fn provider_unavailable() -> TalosError {
    TalosError::new(
        ErrorCode::ProviderUnavailable,
        "Agent Provider is unavailable on this Computer.",
    )
}

fn is_system_agent(id: &str) -> bool {
    matches!(id, "default" | "system")
}
fn validate_fields(name: &str) -> TalosResult<()> {
    if name.trim().is_empty() || name.chars().count() > 256 {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Agent name must contain 1-256 characters.",
        ));
    }
    Ok(())
}
fn revision_conflict() -> TalosError {
    TalosError::new(
        ErrorCode::Conflict,
        "Agent definition changed; reload before retrying.",
    )
}
fn not_found() -> TalosError {
    TalosError::new(
        ErrorCode::ResourceNotFound,
        "Agent definition does not exist.",
    )
}
fn busy() -> TalosError {
    TalosError::new(
        ErrorCode::Conflict,
        "Agent definition cannot change while execution or an interaction is active.",
    )
}

#[cfg(test)]
#[path = "definitions_tests.rs"]
mod tests;
