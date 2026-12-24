//! Durable Agent definitions and publication through existing execution owners.
use crate::config::ConfigReloadPlan;
use crate::manager::plugins::PluginManagerService;
use agent_protocol::*;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, RwLock};
use talos_agent::{AgentDefinition, AgentDefinitionLoader, ProviderInstanceKey};
use talos_config::{
    AgentDefinitionConfig, AgentProviderConfig, AgentWorkspaceScope, ExternalAgentLaunchConfig,
    YamlConfigStore,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{
    AgentDefinitionInfo, AgentProviderKind, AgentProviderUnavailableReason as Reason,
};

pub(crate) type ProviderConfigPrepare =
    dyn Fn(&talos_config::Config, &AgentDefinition) -> TalosResult<ConfigReloadPlan> + Send + Sync;

pub(crate) type ProviderOnlyConfigPrepare =
    dyn Fn(&talos_config::Config) -> TalosResult<ConfigReloadPlan> + Send + Sync;

pub(crate) trait RuntimeAgentFactory: Send + Sync {
    fn config(&self) -> &Arc<RwLock<talos_config::Config>>;
    fn execution_store(&self) -> &Arc<talos_store::SqliteExecutionStore>;
    fn plugin_manager(&self) -> &PluginManagerService;
    fn provider_env(&self) -> &BTreeMap<String, String>;
    fn launch_environment(&self, launch: &ExternalAgentLaunchConfig) -> BTreeMap<String, String>;
    fn prepare(
        &self,
        definition: AgentDefinition,
        config: &talos_config::Config,
    ) -> TalosResult<AgentRuntime>;
    fn prepare_provider(
        &self,
        kind: AgentProviderKind,
        config: &talos_config::Config,
    ) -> TalosResult<ProviderRuntime>;
    fn check_provider(
        &self,
        kind: AgentProviderKind,
        env: &BTreeMap<String, String>,
    ) -> Option<Reason>;
    #[cfg(feature = "acp-provisioning")]
    fn start_provisioning(&self, tasks: &talos_guard_task::GuardTasks);
}

#[derive(Clone)]
pub(crate) struct ProviderRuntime {
    pub(crate) kind: AgentProviderKind,
    pub(crate) harness: Option<Arc<dyn AgentHarness>>,
    pub(crate) prepare_config: Arc<ProviderOnlyConfigPrepare>,
}

#[derive(Clone)]
pub(crate) struct AgentRuntime {
    pub(crate) agent_id: String,
    pub(crate) harness: Option<Arc<dyn AgentHarness>>,
    pub(crate) definition: Arc<RwLock<AgentDefinition>>,
    pub(crate) admission_gate: Arc<tokio::sync::RwLock<bool>>,
    pub(crate) prepare_config: Arc<ProviderConfigPrepare>,
}

#[derive(Clone)]
pub struct AgentDefinitions {
    pub(crate) factory: Arc<dyn RuntimeAgentFactory>,
    providers: Arc<RwLock<Vec<ProviderRuntime>>>,
    definitions: Arc<RwLock<Vec<AgentRuntime>>>,
    target_harnesses: crate::agent::InstanceHarnesses,
    inventory_changes: tokio::sync::watch::Sender<()>,
    retired_drains: Arc<std::sync::Mutex<Vec<tokio::task::JoinHandle<()>>>>,
    retired_pending: Arc<std::sync::Mutex<Vec<Arc<dyn AgentHarness>>>>,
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
                    .check_provider(
                        definition.provider_kind(),
                        &agents.factory.launch_environment(launch),
                    )
                    .is_none()
        })
    }
}

impl AgentDefinitions {
    pub(crate) fn new(
        factory: Arc<dyn RuntimeAgentFactory>,
        target_harnesses: crate::agent::InstanceHarnesses,
    ) -> TalosResult<Self> {
        let config = factory
            .config()
            .read()
            .expect("Execution config lock")
            .clone();
        let providers = AgentProviderKind::ALL
            .into_iter()
            .map(|kind| factory.prepare_provider(kind, &config))
            .collect::<TalosResult<Vec<_>>>()?;
        let definitions = AgentDefinitionLoader::load(&config.agent)?
            .into_iter()
            .map(|definition| factory.prepare(definition, &config))
            .collect::<TalosResult<Vec<_>>>()?;
        target_harnesses.replace(routes(&providers, &definitions));
        let (inventory_changes, _) = tokio::sync::watch::channel(());
        Ok(Self {
            factory,
            providers: Arc::new(RwLock::new(providers)),
            definitions: Arc::new(RwLock::new(definitions)),
            target_harnesses,
            inventory_changes,
            retired_drains: Arc::new(std::sync::Mutex::new(Vec::new())),
            retired_pending: Arc::new(std::sync::Mutex::new(Vec::new())),
        })
    }

    pub(crate) fn updates(&self) -> tokio::sync::watch::Receiver<()> {
        self.inventory_changes.subscribe()
    }

    pub(crate) fn harnesses(&self) -> Vec<(ProviderInstanceKey, Arc<dyn AgentHarness>)> {
        routes(
            &self.providers.read().expect("Execution providers lock"),
            &self.definitions.read().expect("Execution definitions lock"),
        )
    }

    pub(crate) fn target_harnesses(&self) -> &crate::agent::InstanceHarnesses {
        &self.target_harnesses
    }

    pub(crate) fn definition_observations(&self) -> Vec<AgentDefinitionObservation> {
        self.definitions
            .read()
            .expect("Execution definitions lock")
            .iter()
            .map(|runtime| {
                let definition = runtime
                    .definition
                    .read()
                    .expect("Execution definition lock");
                AgentDefinitionObservation {
                    system: is_system_agent(&definition.id),
                    agent_id: definition.id.clone(),
                    conversation_session_id: definition.conversation_session_id.clone(),
                    name: definition.name.clone(),
                    enabled: definition.enabled,
                    provider_kind: definition.provider_kind(),
                    provider_available: runtime.available_harness(self, &definition).is_some(),
                    definition_revision: definition.revision,
                }
            })
            .collect()
    }

    fn definition_store(&self) -> YamlConfigStore {
        let config = self.factory.config().read().expect("Execution config lock");
        YamlConfigStore::with_env_path(config.source_path(), config.talos_paths().env_file)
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
                    .expect("Execution definition lock");
                runtime
                    .available_harness(self, &definition)
                    .cloned()
                    .ok_or_else(provider_unavailable)
            }
        }
    }

    fn read_definition(&self, id: &str) -> TalosResult<AgentDefinitionInfo> {
        let runtime = self.runtime(id).ok_or_else(not_found)?;
        let definition = runtime
            .definition
            .read()
            .expect("Execution definition lock");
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

    fn prepare_definitions(&self, next: &[AgentDefinitionConfig]) -> TalosResult<ConfigReloadPlan> {
        let mut candidate = self
            .factory
            .config()
            .read()
            .expect("Execution config lock")
            .clone();
        candidate.agent.agents = candidate.resolve_agent_definitions(next)?;
        self.prepare_config(candidate)
    }

    fn resolve_definitions(
        &self,
        definitions: &[AgentDefinitionConfig],
    ) -> TalosResult<Vec<AgentDefinitionConfig>> {
        self.factory
            .config()
            .read()
            .expect("Execution config lock")
            .resolve_agent_definitions(definitions)
    }

    pub(crate) fn prepare_config(
        &self,
        candidate: talos_config::Config,
    ) -> TalosResult<ConfigReloadPlan> {
        let config = self.factory.config().clone();
        let definitions = AgentDefinitionLoader::load(&candidate.agent)?;
        let mut current = self
            .definitions
            .read()
            .expect("Execution definitions lock")
            .iter()
            .map(|runtime| (runtime.agent_id.clone(), runtime.clone()))
            .collect::<HashMap<_, _>>();
        let mut prepared = Vec::with_capacity(definitions.len());
        let mut provider_updates = Vec::new();
        for definition in definitions {
            // Disabled definitions retain exact Session routes, including after restart.
            let runtime = match current.remove(&definition.id) {
                Some(runtime) => {
                    let update = (runtime.prepare_config)(&candidate, &definition)?;
                    provider_updates.push((runtime.definition.clone(), update, definition));
                    runtime
                }
                None => self.factory.prepare(definition, &candidate)?,
            };
            prepared.push(runtime);
        }
        let provider_reloads = self
            .providers
            .read()
            .expect("Execution providers lock")
            .iter()
            .map(|runtime| (runtime.prepare_config)(&candidate))
            .collect::<TalosResult<Vec<_>>>()?;
        let retired: Vec<Arc<dyn AgentHarness>> = current
            .into_values()
            .filter_map(|runtime| runtime.harness)
            .collect();
        let manager = self.clone();
        Ok(ConfigReloadPlan::new(move || {
            let harnesses = {
                let mut config = config.write().expect("Execution config lock");
                let providers = manager.providers.read().expect("Execution providers lock");
                let mut runtimes = manager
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
                *runtimes = prepared;
                routes(&providers, &runtimes)
            };
            manager.target_harnesses.replace(harnesses);
            manager.schedule_retired_drains(retired);
            manager.inventory_changes.send_replace(());
        }))
    }

    fn schedule_retired_drains(&self, retired: Vec<Arc<dyn AgentHarness>>) {
        if retired.is_empty() {
            return;
        }
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let mut drains = self.retired_drains.lock().expect("retired drains lock");
            drains.retain(|task| !task.is_finished());
            for harness in retired {
                let task = handle.spawn(async move {
                    if let Err(error) = harness.drain(std::time::Duration::from_secs(30)).await {
                        talos_logging::report_error(&error);
                    }
                });
                drains.push(task);
            }
        } else {
            self.retired_pending
                .lock()
                .expect("retired pending lock")
                .extend(retired);
        }
    }

    pub(crate) async fn drain_retired(&self, timeout: std::time::Duration) -> TalosResult<()> {
        let deadline = tokio::time::Instant::now() + timeout;
        let pending =
            std::mem::take(&mut *self.retired_pending.lock().expect("retired pending lock"));
        for harness in pending {
            let remaining = deadline
                .checked_duration_since(tokio::time::Instant::now())
                .ok_or_else(|| {
                    TalosError::new(ErrorCode::Timeout, "Retired Agent drain timed out.")
                })?;
            harness
                .drain(remaining)
                .await
                .inspect_err(talos_logging::report_error)?;
        }
        let drains = std::mem::take(&mut *self.retired_drains.lock().expect("retired drains lock"));
        for task in drains {
            let remaining = deadline
                .checked_duration_since(tokio::time::Instant::now())
                .ok_or_else(|| {
                    TalosError::new(ErrorCode::Timeout, "Retired Agent drain timed out.")
                })?;
            let _ = tokio::time::timeout(remaining, task).await;
        }
        Ok(())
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
    pub fn create(
        &self,
        _context: EnvironmentContext,
        params: AgentDefinitionCreateParams,
    ) -> AgentFuture<'_, TalosResult<AgentDefinitionInfo>> {
        Box::pin(async move {
            let mut params = params;
            params.name = params.name.trim().to_owned();
            talos_config::validate_agent_id(&params.agent_id)?;
            if is_system_agent(&params.agent_id) {
                return Err(TalosError::new(
                    ErrorCode::PermissionDenied,
                    "System Agent identities are reserved.",
                ));
            }
            validate_fields(&params.name)?;
            let _publication = self.factory.plugin_manager().begin_publication().await;
            let store = self.definition_store();
            let previous = store.load_agent_definitions_raw()?;
            let resolved = self.resolve_definitions(&previous)?;
            if let Some(existing) = self.match_existing_create(&params)? {
                definition_index(&resolved, &params.agent_id, existing.definition_revision)?;
                if !existing.provider_available {
                    return Err(provider_unavailable());
                }
                return Ok(existing);
            }
            self.require_default_provider(params.provider_kind)?;
            if resolved
                .iter()
                .any(|definition| definition.id.trim() == params.agent_id)
            {
                return Err(disk_conflict());
            }
            let mut next = previous.clone();
            let definition = AgentDefinitionConfig {
                id: params.agent_id.clone(),
                name: params.name,
                enabled: params.enabled,
                description: nonempty_description(params.description),
                revision: 0,
                workspace_scope: AgentWorkspaceScope::Agent,
                conversation_session_id: Some(uuid::Uuid::new_v4().to_string()),
                provider: (params.provider_kind != AgentProviderKind::Kernel)
                    .then(|| provider_config(params.provider_kind)),
            };
            next.push(definition);
            let plan = self.prepare_definitions(&next)?;
            store.save_agent_definition(&previous, previous.len(), next.last())?;
            plan.publish();
            self.read_definition(&params.agent_id)
        })
    }
    pub fn update(
        &self,
        _context: EnvironmentContext,
        params: AgentDefinitionUpdateParams,
    ) -> AgentFuture<'_, TalosResult<AgentDefinitionInfo>> {
        Box::pin(async move {
            let mut params = params;
            params.name = params.name.trim().to_owned();
            validate_fields(&params.name)?;
            let _publication = self.factory.plugin_manager().begin_publication().await;
            let existing = self.read_definition(&params.agent_id)?;
            if existing.system {
                return Err(TalosError::new(
                    ErrorCode::PermissionDenied,
                    "System Agent definitions are read-only.",
                ));
            }
            let store = self.definition_store();
            let previous = store.load_agent_definitions_raw()?;
            let resolved = self.resolve_definitions(&previous)?;
            let index =
                definition_index(&resolved, &params.agent_id, existing.definition_revision)?;
            // Equal retries need no second YAML write after an uncertain coordinated response.
            if existing.name == params.name
                && existing.enabled == params.enabled
                && existing.description == params.description
            {
                return Ok(existing);
            }
            if params.expected_definition_revision != existing.definition_revision {
                return Err(disk_conflict());
            }
            let mut next = previous.clone();
            let definition = &mut next[index];
            if existing.name != params.name {
                definition.name = params.name;
            }
            definition.enabled = params.enabled;
            definition.description = nonempty_description(params.description);
            let plan = self.prepare_definitions(&next)?;
            store.save_agent_definition(&previous, index, next.get(index))?;
            plan.publish();
            self.read_definition(&params.agent_id)
        })
    }
    pub fn delete(
        &self,
        _context: EnvironmentContext,
        params: AgentDefinitionDeleteParams,
    ) -> AgentFuture<'_, TalosResult<()>> {
        Box::pin(async move {
            let publication = self.factory.plugin_manager().begin_publication().await;
            let Some(removed) = self.runtime(&params.agent_id) else {
                let raw = self.definition_store().load_agent_definitions_raw()?;
                if self
                    .resolve_definitions(&raw)?
                    .iter()
                    .any(|definition| definition.id.trim() == params.agent_id)
                {
                    return Err(disk_conflict());
                }
                return Ok(());
            };
            if is_system_agent(&params.agent_id) {
                return Err(TalosError::new(
                    ErrorCode::PermissionDenied,
                    "System Agents cannot be deleted.",
                ));
            }
            let mut admission = removed
                .admission_gate
                .clone()
                .try_write_owned()
                .map_err(|_| busy())?;
            if self
                .factory
                .execution_store()
                .has_unfinished_agent_turns(&params.agent_id)
                .await?
            {
                return Err(busy());
            }
            let store = self.definition_store();
            let previous = store.load_agent_definitions_raw()?;
            let published_revision = removed
                .definition
                .read()
                .expect("Execution definition lock")
                .revision;
            if params.expected_definition_revision != published_revision {
                return Err(disk_conflict());
            }
            let index = definition_index(
                &self.resolve_definitions(&previous)?,
                &params.agent_id,
                published_revision,
            )?;
            let mut next = previous.clone();
            next.remove(index);
            let plan = self.prepare_definitions(&next)?;
            store.save_agent_definition(&previous, index, /*replacement*/ None)?;
            plan.publish();
            *admission = false;
            drop(admission);
            drop(publication);
            // Provider resources close after the durable removal. Canonical history and files stay intact.
            if let Some(harness) = removed.harness {
                harness.shutdown(std::time::Duration::from_secs(5)).await?;
            }
            Ok(())
        })
    }
}

pub(crate) fn external_launch(
    provider: &AgentProviderConfig,
) -> Option<&ExternalAgentLaunchConfig> {
    match provider {
        AgentProviderConfig::Kernel { .. } => None,
        AgentProviderConfig::Codex { launch }
        | AgentProviderConfig::Antigravity { launch }
        | AgentProviderConfig::Claude { launch }
        | AgentProviderConfig::Pi { launch } => Some(launch),
    }
}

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
    #[cfg(feature = "acp-provisioning")]
    pub(crate) fn start_provisioning(&self, tasks: &talos_guard_task::GuardTasks) {
        self.factory.start_provisioning(tasks);
    }

    /// Check the standard launch entrypoint without starting the adapter.
    pub(crate) fn unavailable_reason(&self, kind: AgentProviderKind) -> Option<Reason> {
        self.factory
            .check_provider(kind, self.factory.provider_env())
    }

    #[cfg(all(test, feature = "acp-codex"))]
    pub(crate) fn check_provider(
        &self,
        kind: AgentProviderKind,
        env: &BTreeMap<String, String>,
    ) -> Option<Reason> {
        self.factory.check_provider(kind, env)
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
fn definition_index(
    definitions: &[AgentDefinitionConfig],
    id: &str,
    published: u64,
) -> TalosResult<usize> {
    let index = definitions
        .iter()
        .position(|definition| definition.id.trim() == id)
        .ok_or_else(disk_conflict)?;
    if definitions[index].content_revision()? != published {
        return Err(disk_conflict());
    }
    Ok(index)
}

fn nonempty_description(description: String) -> Option<String> {
    (!description.is_empty()).then_some(description)
}
fn disk_conflict() -> TalosError {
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
