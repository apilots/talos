//! Durable personal Agent definitions and publication through existing Worker owners.
use crate::config::ConfigReloadPlan;
use agent_protocol::*;
use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use talos_agent::{AgentDefinition, AgentDefinitionLoader};
use talos_config::{
    AgentDefinitionConfig, AgentProviderConfig, AgentWorkspaceScope, YamlConfigStore,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{
    AgentDefinitionInfo, AgentProviderKind, AgentProviderUnavailableReason as Reason,
};

pub(crate) type ProviderConfigPrepare =
    dyn Fn(&talos_config::Config, &AgentDefinition) -> TalosResult<ConfigReloadPlan> + Send + Sync;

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
    factory: crate::definition_factory::DefinitionFactory,
    #[cfg(feature = "acp-provisioning")]
    home: std::path::PathBuf,
    definitions: Arc<RwLock<Vec<AgentRuntime>>>,
    router: talos_agent::AgentRouter,
    deployment_changes: tokio::sync::watch::Sender<()>,
}

impl AgentRuntime {
    fn available_harness(
        &self,
        agents: &AgentDefinitions,
        definition: &AgentDefinition,
    ) -> Option<&Arc<dyn AgentHarness>> {
        self.harness.as_ref().filter(|_| {
            let Some(launch) = crate::definition_factory::external_launch(&definition.provider)
            else {
                return true;
            };
            launch.command.is_some()
                || agents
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
        factory: crate::definition_factory::DefinitionFactory,
        router: talos_agent::AgentRouter,
    ) -> TalosResult<Self> {
        let config = factory.config.read().expect("Worker config lock").clone();
        let definitions = runtime_definitions(&config)?
            .into_iter()
            .map(|definition| factory.prepare(definition, &config))
            .collect::<TalosResult<Vec<_>>>()?;
        router.replace(routes(&definitions));
        let (deployment_changes, _) = tokio::sync::watch::channel(());
        Ok(Self {
            factory,
            #[cfg(feature = "acp-provisioning")]
            home: config.talos_paths().talos_home,
            definitions: Arc::new(RwLock::new(definitions)),
            router,
            deployment_changes,
        })
    }

    pub(crate) fn updates(&self) -> tokio::sync::watch::Receiver<()> {
        self.deployment_changes.subscribe()
    }

    pub(crate) fn harnesses(&self) -> Vec<(String, Arc<dyn AgentHarness>)> {
        routes(&self.definitions.read().expect("Worker definitions lock"))
            .into_iter()
            .filter_map(|(id, harness)| harness.map(|harness| (id, harness)))
            .collect()
    }

    fn definition_observations(&self) -> Vec<AgentDefinitionObservation> {
        self.definitions
            .read()
            .expect("Worker definitions lock")
            .iter()
            .map(|runtime| {
                let definition = runtime.definition.read().expect("Worker definition lock");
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
        let config = self.factory.config.read().expect("Worker config lock");
        YamlConfigStore::with_env_path(config.source_path(), config.talos_paths().env_file)
    }

    fn runtime(&self, id: &str) -> Option<AgentRuntime> {
        self.definitions
            .read()
            .expect("Worker definitions lock")
            .iter()
            .find(|runtime| runtime.agent_id == id)
            .cloned()
    }

    pub(crate) fn policy_for_session(
        &self,
        agent_id: &str,
        session_id: &str,
    ) -> Result<(), String> {
        let Some(runtime) = self.runtime(agent_id) else {
            return Err("Target Agent is unavailable.".to_owned());
        };
        let definition = runtime.definition.read().expect("Worker definition lock");
        if !definition.enabled {
            return Err("Target Agent is disabled.".to_owned());
        }
        if definition
            .conversation_session_id
            .as_deref()
            .is_some_and(|id| id != session_id)
        {
            return Err("Target Session scope or ownership is no longer valid.".to_owned());
        }
        Ok(())
    }

    pub(crate) fn router(&self) -> &talos_agent::AgentRouter {
        &self.router
    }

    pub(crate) fn workspace(
        &self,
        context: &WorkerEnvironmentContext,
        agent_id: &str,
    ) -> TalosResult<talos_config::EffectiveWorkspace> {
        let runtime = self.runtime(agent_id).ok_or_else(not_found)?;
        let scope = runtime
            .definition
            .read()
            .expect("Worker definition lock")
            .workspace_scope;
        let config = self.factory.config.read().expect("Worker config lock");
        config.resolve_scoped_agent_workspace(
            context
                .workspace_id
                .as_deref()
                .unwrap_or(config.default_workspace_id()),
            &context.user_id,
            agent_id,
            scope,
        )
    }

    /// Discover a Provider before an Agent exists. Never publish a route or write a definition.
    pub(crate) async fn provider_models(
        &self,
        context: &WorkerEnvironmentContext,
        kind: AgentProviderKind,
        refresh: bool,
    ) -> TalosResult<talos_types::ModelListResponse> {
        self.require_default_provider(kind)?;
        let config = self
            .factory
            .config
            .read()
            .expect("Worker config lock")
            .clone();
        let workspace = config.resolve_workspace(
            context
                .workspace_id
                .as_deref()
                .unwrap_or(config.default_workspace_id()),
            &context.user_id,
        )?;
        let definition = AgentDefinition {
            id: "catalog".into(),
            name: String::new(),
            enabled: true,
            description: String::new(),
            conversation_session_id: None,
            revision: 1,
            workspace_scope: AgentWorkspaceScope::User,
            provider: provider_config(kind).ok_or_else(not_found)?,
        };
        let harness = self
            .factory
            .prepare(definition, &config)?
            .harness
            .ok_or_else(not_found)?;
        let result = harness.model_catalog(workspace, refresh).await;
        harness.shutdown(std::time::Duration::from_secs(5)).await?;
        result?.ok_or_else(not_found)
    }

    pub(crate) fn catalog_harness(&self, id: &str) -> TalosResult<Arc<dyn AgentHarness>> {
        let runtime = self.runtime(id).ok_or_else(not_found)?;
        let definition = runtime.definition.read().expect("Worker definition lock");
        runtime
            .available_harness(self, &definition)
            .cloned()
            .ok_or_else(provider_unavailable)
    }

    fn read_definition(&self, id: &str) -> TalosResult<AgentDefinitionInfo> {
        let runtime = self.runtime(id).ok_or_else(not_found)?;
        let definition = runtime.definition.read().expect("Worker definition lock");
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
            .config
            .read()
            .expect("Worker config lock")
            .clone();
        candidate.agent.agents = candidate.resolve_agent_definitions(next)?;
        self.prepare_config(candidate)
    }

    fn resolve_definitions(
        &self,
        definitions: &[AgentDefinitionConfig],
    ) -> TalosResult<Vec<AgentDefinitionConfig>> {
        self.factory
            .config
            .read()
            .expect("Worker config lock")
            .resolve_agent_definitions(definitions)
    }

    pub(crate) fn prepare_config(
        &self,
        candidate: talos_config::Config,
    ) -> TalosResult<ConfigReloadPlan> {
        let config = self.factory.config.clone();
        let definitions = runtime_definitions(&candidate)?;
        let mut current = self
            .definitions
            .read()
            .expect("Worker definitions lock")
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
        let worker = self.clone();
        Ok(ConfigReloadPlan::new(move || {
            let harnesses = {
                let mut config = config.write().expect("Worker config lock");
                let mut runtimes = worker.definitions.write().expect("Worker definitions lock");
                for (binding, update, definition) in provider_updates {
                    update.publish();
                    *binding.write().expect("Worker definition lock") = definition;
                }
                *config = candidate;
                *runtimes = prepared;
                routes(&runtimes)
            };
            worker.router.replace(harnesses);
            worker.deployment_changes.send_replace(());
        }))
    }
}

impl AgentDefinitions {
    pub fn list(
        &self,
        _context: WorkerEnvironmentContext,
    ) -> AgentFuture<'_, TalosResult<AgentDefinitionListResult>> {
        Box::pin(async move {
            let _publication = self.factory.plugin_manager.begin_publication().await;
            Ok(AgentDefinitionListResult {
                data: self.definition_observations(),
            })
        })
    }
    pub fn read(
        &self,
        _context: WorkerEnvironmentContext,
        params: AgentDefinitionReadParams,
    ) -> AgentFuture<'_, TalosResult<AgentDefinitionInfo>> {
        Box::pin(async move {
            let _publication = self.factory.plugin_manager.begin_publication().await;
            self.read_definition(&params.agent_id)
        })
    }
    pub fn create(
        &self,
        _context: WorkerEnvironmentContext,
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
            let _publication = self.factory.plugin_manager.begin_publication().await;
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
                provider: provider_config(params.provider_kind),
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
        _context: WorkerEnvironmentContext,
        params: AgentDefinitionUpdateParams,
    ) -> AgentFuture<'_, TalosResult<AgentDefinitionInfo>> {
        Box::pin(async move {
            let mut params = params;
            params.name = params.name.trim().to_owned();
            validate_fields(&params.name)?;
            let _publication = self.factory.plugin_manager.begin_publication().await;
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
        _context: WorkerEnvironmentContext,
        params: AgentDefinitionDeleteParams,
    ) -> AgentFuture<'_, TalosResult<()>> {
        Box::pin(async move {
            let publication = self.factory.plugin_manager.begin_publication().await;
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
                .execution_store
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
                .expect("Worker definition lock")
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

pub(crate) fn runtime_definitions(
    config: &talos_config::Config,
) -> TalosResult<Vec<AgentDefinition>> {
    let mut definitions = AgentDefinitionLoader::load(&config.agent)?;
    for kind in [
        AgentProviderKind::Codex,
        AgentProviderKind::Antigravity,
        AgentProviderKind::Pi,
        AgentProviderKind::Claude,
    ] {
        if let (Some(_), Some(id), Some(provider)) = (
            default_provider_command(kind),
            kind.session_agent_id(),
            provider_config(kind),
        ) {
            definitions.push(AgentDefinition {
                id: id.into(),
                name: id.into(),
                enabled: true,
                description: String::new(),
                conversation_session_id: None,
                revision: 1,
                workspace_scope: AgentWorkspaceScope::User,
                provider,
            });
        }
    }
    Ok(definitions)
}

fn routes(runtimes: &[AgentRuntime]) -> Vec<(String, Option<Arc<dyn AgentHarness>>)> {
    let mut routes = runtimes
        .iter()
        .map(|runtime| {
            let disabled = !runtime
                .definition
                .read()
                .expect("Worker definition lock")
                .enabled;
            (
                disabled,
                (runtime.agent_id.clone(), runtime.harness.clone()),
            )
        })
        .collect::<Vec<_>>();
    routes.sort_by_key(|(disabled, _)| *disabled);
    routes.into_iter().map(|(_, route)| route).collect()
}

fn provider_config(kind: AgentProviderKind) -> Option<AgentProviderConfig> {
    match kind {
        AgentProviderKind::Kernel => None,
        AgentProviderKind::Codex => Some(AgentProviderConfig::Codex {
            launch: Default::default(),
        }),
        AgentProviderKind::Antigravity => Some(AgentProviderConfig::Antigravity {
            launch: Default::default(),
        }),
        AgentProviderKind::Claude => Some(AgentProviderConfig::Claude {
            launch: Default::default(),
        }),
        AgentProviderKind::Pi => Some(AgentProviderConfig::Pi {
            launch: Default::default(),
        }),
    }
}

// Keep compiled routes registered so installing an adapter does not require a restart.
fn default_provider_command(kind: AgentProviderKind) -> Option<&'static str> {
    #[cfg(feature = "acp-provisioning")]
    if let Some(adapter) = crate::provisioning::adapter(kind) {
        return Some(adapter.command);
    }
    match kind {
        #[cfg(feature = "acp-antigravity")]
        AgentProviderKind::Antigravity => Some(talos_agent_provider_antigravity::DEFAULT_COMMAND),
        _ => None,
    }
}

impl AgentDefinitions {
    #[cfg(feature = "acp-provisioning")]
    pub(crate) fn start_provisioning(&self, tasks: &talos_guard_task::GuardTasks) {
        crate::provisioning::register(
            tasks,
            self.home.clone(),
            self.factory.provider_env["PATH"].clone(),
        );
    }

    /// Check the standard launch entrypoint without starting the adapter.
    pub(crate) fn unavailable_reason(&self, kind: AgentProviderKind) -> Option<Reason> {
        self.check_provider(kind, &self.factory.provider_env)
    }

    fn check_provider(
        &self,
        kind: AgentProviderKind,
        env: &std::collections::BTreeMap<String, String>,
    ) -> Option<Reason> {
        if kind == AgentProviderKind::Kernel {
            return None;
        }
        #[cfg(feature = "acp-provisioning")]
        if let Some(adapter) = crate::provisioning::adapter(kind) {
            return adapter.discover(&self.home, env);
        }
        let Some(command) = default_provider_command(kind) else {
            return Some(Reason::NotBundled);
        };
        talos_fs::find_executable_in_env(command.as_ref(), env)
            .is_none()
            .then_some(Reason::MissingCli)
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
        "Agent Provider is unavailable on this Worker.",
    )
}

fn is_system_agent(id: &str) -> bool {
    matches!(id, "default" | "system") || AgentProviderKind::is_session_agent_id(id)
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
