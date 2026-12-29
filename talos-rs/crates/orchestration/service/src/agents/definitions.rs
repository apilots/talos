//! Durable Agent definitions and publication through existing execution owners.
use super::{
    external_launch, prepare_agent_with_factory, prepare_provider_with_factory, AgentRuntime,
    ProviderRuntime, RuntimeAgentFactory,
};
use crate::config::ConfigReloadPlan;
use agent_protocol::*;
use std::sync::atomic::Ordering;
use std::sync::{Arc, RwLock};
use talos_agent::{AgentDefinition, AgentDefinitionLoader, ProviderInstanceKey};
use talos_config::{AgentDefinitionConfig, AgentProviderConfig, AgentWorkspaceScope};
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
}

impl AgentRuntime {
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
    pub fn new(
        factory: Arc<dyn RuntimeAgentFactory>,
        target_harnesses: crate::agents::InstanceHarnesses,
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
        let definitions = AgentDefinitionLoader::load(&config.agent)?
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

    fn definition_observations(&self) -> Vec<AgentDefinitionObservation> {
        let runtimes = self
            .definitions
            .read()
            .expect("Execution definitions lock")
            .clone();
        runtimes
            .into_iter()
            .map(|runtime| {
                let definition = runtime
                    .definition
                    .read()
                    .expect("Execution definition lock")
                    .clone();
                AgentDefinitionObservation::from(
                    &definition.info(runtime.available_harness(self, &definition).is_some()),
                )
            })
            .collect()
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
                let runtime = self.runtime(agent_id).ok_or_else(not_found)?;
                let scope = runtime
                    .definition
                    .read()
                    .expect("Execution definition lock")
                    .workspace_scope;
                config.resolve_scoped_agent_workspace(
                    workspace_id,
                    &context.user_id,
                    agent_id,
                    scope,
                )
            }
        }
    }

    /// Discover a Provider's model catalog using the ordinary `Provider` harness.
    pub(crate) async fn provider_models(
        &self,
        context: &EnvironmentContext,
        kind: AgentProviderKind,
        refresh: bool,
    ) -> TalosResult<talos_types::ModelListResponse> {
        self.require_default_provider(kind)?;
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
        let harness = self.target_harnesses.harness(&key)?;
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
        let runtime = self.runtime(id).ok_or_else(not_found)?;
        let definition = runtime
            .definition
            .read()
            .expect("Execution definition lock")
            .clone();
        Ok(definition.info(runtime.available_harness(self, &definition).is_some()))
    }

    fn match_existing_create(
        &self,
        params: &AgentDefinitionCreateParams,
    ) -> TalosResult<Option<AgentDefinitionInfo>> {
        let existing = match self.read_definition(&params.agent_id) {
            Ok(existing) => existing,
            Err(error) if error.is_code(ErrorCode::ResourceNotFound) => return Ok(None),
            Err(error) => return Err(error),
        };
        if existing.name == params.name
            && existing.enabled == params.enabled
            && existing.description == params.description
            && existing.provider_kind == params.provider_kind
        {
            return Ok(Some(existing));
        }
        Err(TalosError::new(
            ErrorCode::Conflict,
            "Agent id already has a different definition.",
        ))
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
        if runtimes.len() != candidate.agent.agents.len() {
            return Err(revision_conflict());
        }
        let mut provider_updates = Vec::with_capacity(runtimes.len());
        for (runtime, entry) in runtimes.into_iter().zip(&candidate.agent.agents) {
            if runtime.agent_id != entry.id {
                return Err(revision_conflict());
            }
            let definition = AgentDefinitionLoader::resolve(&candidate.agent, entry)?;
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
    pub fn list(
        &self,
        _context: EnvironmentContext,
    ) -> AgentFuture<'_, TalosResult<AgentDefinitionListResult>> {
        Box::pin(async move {
            let _publication = self.factory.plugin_manager().begin_publication().await;
            Ok(AgentDefinitionListResult {
                data: self.definition_observations(),
            })
        })
    }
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
    let mut agent_routes = runtimes
        .iter()
        .filter_map(|runtime| {
            let harness = runtime.harness.clone()?;
            let disabled = !runtime
                .definition
                .read()
                .expect("Execution definition lock")
                .enabled;
            Some((
                disabled,
                (
                    ProviderInstanceKey::Agent(runtime.agent_id.clone()),
                    harness,
                ),
            ))
        })
        .collect::<Vec<_>>();
    agent_routes.sort_by_key(|(disabled, _)| *disabled);
    routes.extend(agent_routes.into_iter().map(|(_, route)| route));
    routes
}

fn provider_config(kind: AgentProviderKind) -> AgentProviderConfig {
    match kind {
        AgentProviderKind::Kernel => AgentProviderConfig::Kernel {
            kernel: Default::default(),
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
fn nonempty_description(description: String) -> Option<String> {
    (!description.is_empty()).then_some(description)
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
