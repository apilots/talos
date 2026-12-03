//! Durable personal Agent definitions and publication through existing Worker owners.
use agent_protocol::*;
use std::sync::Arc;
use talos_agent::AgentDefinitionLoader;
use talos_config::{
    AgentDefinitionConfig, AgentProviderConfig, AgentWorkspaceScope, ConfigStore, YamlConfigStore,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_service::ConfigReloadPlan;
use talos_types::{AgentDefinitionInfo, AgentProviderCatalog, AgentProviderKind};

#[derive(Clone)]
pub(crate) struct WorkerDefinitions {
    factory: crate::definition_factory::DefinitionFactory,
    definitions: Arc<
        std::sync::RwLock<std::collections::BTreeMap<String, Arc<crate::harness::WorkerHarness>>>,
    >,
    execution_boundary: std::sync::Weak<std::sync::Mutex<Option<crate::rpc_host::WorkerBoundary>>>,
    deployment_changes: tokio::sync::watch::Sender<()>,
}

impl crate::TalosWorker {
    pub(crate) fn agent_definitions(&self) -> WorkerDefinitions {
        self.agents.clone()
    }
    pub fn definition_snapshot(&self) -> TalosResult<Vec<AgentDefinitionInfo>> {
        self.agent_definitions().definition_snapshot()
    }

    pub fn deployment_updates(&self) -> tokio::sync::watch::Receiver<()> {
        self.agents.updates()
    }
}

impl WorkerDefinitions {
    pub(crate) fn new(
        factory: crate::definition_factory::DefinitionFactory,
        boundary: std::sync::Weak<std::sync::Mutex<Option<crate::rpc_host::WorkerBoundary>>>,
    ) -> TalosResult<Self> {
        let config = factory.config.read().expect("Worker config lock");
        let definitions = AgentDefinitionLoader::load(&config.agent)?;
        drop(config);
        let definitions = definitions
            .into_iter()
            .map(|definition| Ok((definition.id.clone(), factory.prepare(&definition)?)))
            .collect::<TalosResult<std::collections::BTreeMap<_, _>>>()?;
        let (deployment_changes, _) = tokio::sync::watch::channel(());
        Ok(Self {
            factory,
            definitions: Arc::new(std::sync::RwLock::new(definitions)),
            execution_boundary: boundary,
            deployment_changes,
        })
    }

    fn updates(&self) -> tokio::sync::watch::Receiver<()> {
        self.deployment_changes.subscribe()
    }

    fn config(&self) -> Arc<std::sync::RwLock<talos_config::Config>> {
        self.factory.config.clone()
    }
    fn plugin_manager(&self) -> talos_service::PluginManagerService {
        self.factory.plugin_manager.clone()
    }
    fn execution_store(&self) -> Arc<talos_store::execution::WorkerExecutionStore> {
        self.factory.execution_store.clone()
    }
    pub(crate) fn harnesses(&self) -> Vec<(String, Arc<dyn AgentHarness>)> {
        let config = self.factory.config.read().expect("Worker config lock");
        let mut definitions =
            AgentDefinitionLoader::load(&config.agent).expect("validated Worker definitions");
        definitions.sort_by_key(|definition| !definition.enabled);
        let runtimes = self.definitions.read().expect("Worker definitions lock");
        definitions
            .into_iter()
            .map(|definition| {
                let harness = runtimes
                    .get(&definition.id)
                    .expect("published definition runtime")
                    .clone();
                (definition.id, harness as Arc<dyn AgentHarness>)
            })
            .collect()
    }

    pub fn definition_snapshot(&self) -> TalosResult<Vec<AgentDefinitionInfo>> {
        let config = self.config();
        let config = config.read().expect("Worker config lock");
        AgentDefinitionLoader::load(&config.agent)
            .map(|definitions| definitions.into_iter().map(info).collect())
    }

    fn definition_store(&self) -> YamlConfigStore {
        let config = self.config();
        let config = config.read().expect("Worker config lock");
        YamlConfigStore::with_env_path(config.source_path(), config.talos_paths().env_file)
    }

    fn read_definition(&self, id: &str) -> TalosResult<AgentDefinitionInfo> {
        self.definition_snapshot()?
            .into_iter()
            .find(|definition| definition.agent_id == id)
            .ok_or_else(not_found)
    }

    fn match_existing_create(
        &self,
        params: &AgentDefinitionCreateParams,
    ) -> TalosResult<Option<AgentDefinitionInfo>> {
        let Some(existing) = self
            .definition_snapshot()?
            .into_iter()
            .find(|definition| definition.agent_id == params.agent_id)
        else {
            return Ok(None);
        };
        if existing.name == params.name
            && existing.enabled == params.enabled
            && existing.description == params.description
            && existing.instructions == params.instructions
            && existing.provider_kind == params.provider_kind
        {
            return Ok(Some(existing));
        }
        Err(TalosError::new(
            ErrorCode::Conflict,
            "Agent id already has a different definition.",
        ))
    }

    fn prepare_definitions(
        &self,
        next: Vec<AgentDefinitionConfig>,
    ) -> TalosResult<ConfigReloadPlan> {
        let config = self.config();
        let mut candidate = config.read().expect("Worker config lock").clone();
        candidate.agent.agents = next;
        self.prepare_config(candidate)
    }

    pub(crate) fn prepare_config(
        &self,
        candidate: talos_config::Config,
    ) -> TalosResult<ConfigReloadPlan> {
        let config = self.config();
        let boundary = self.execution_boundary.upgrade().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Worker definition owner is no longer available.",
            )
        })?;
        let definitions = AgentDefinitionLoader::load(&candidate.agent)?;
        let current = self
            .definitions
            .read()
            .expect("Worker definitions lock")
            .clone();
        let mut prepared = std::collections::BTreeMap::new();
        let mut kernel_updates = Vec::new();
        for definition in &definitions {
            // Disabled definitions retain exact Session routes, including after restart.
            let runtime = match current.get(&definition.id) {
                Some(runtime) => runtime.clone(),
                None => self.factory.prepare(definition)?,
            };
            let AgentProviderConfig::Kernel { mut kernel } = definition.provider.clone();
            if definition.conversation_session_id.is_some() {
                kernel.prompt.agent_name = Some(definition.name.clone());
                kernel.prompt.agent_instructions = definition.instructions.clone();
            }
            crate::output_logs::validate_policy(&candidate, &kernel)?;
            kernel_updates.push((runtime.provider.clone(), kernel));
            prepared.insert(definition.id.clone(), runtime);
        }
        let worker = self.clone();
        Ok(ConfigReloadPlan::new(move || {
            {
                let mut config = config.write().expect("Worker config lock");
                let mut runtimes = worker.definitions.write().expect("Worker definitions lock");
                for (provider, kernel) in kernel_updates {
                    provider.reload_kernel_config(kernel);
                }
                *config = candidate;
                *runtimes = prepared;
            }
            let harnesses = worker.harnesses();
            if let Some(boundary) = boundary.lock().expect("Worker boundary lock").as_ref() {
                boundary.host.adapter().replace_harnesses(harnesses.clone());
            }
            worker.deployment_changes.send_replace(());
        }))
    }
}

impl WorkerAgentDefinitions for WorkerDefinitions {
    fn providers(
        &self,
        _context: WorkerEnvironmentContext,
    ) -> AgentFuture<'_, TalosResult<AgentProviderCatalog>> {
        Box::pin(async move { Ok(self.factory.providers()) })
    }

    fn list(
        &self,
        _context: WorkerEnvironmentContext,
        _params: AgentDefinitionListParams,
    ) -> AgentFuture<'_, TalosResult<AgentDefinitionListResult>> {
        Box::pin(async move {
            self.definition_snapshot()
                .map(|data| AgentDefinitionListResult { data })
        })
    }
    fn read(
        &self,
        _context: WorkerEnvironmentContext,
        params: AgentDefinitionReadParams,
    ) -> AgentFuture<'_, TalosResult<AgentDefinitionInfo>> {
        Box::pin(async move { self.read_definition(&params.agent_id) })
    }
    fn create(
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
            validate_fields(&params.name, &params.instructions)?;
            if let Some(existing) = self.match_existing_create(&params)? {
                return Ok(existing);
            }
            let _gate = self
                .plugin_manager()
                .execution_gate()
                .try_read_owned()
                .map_err(|_| busy())?;
            let _publication = self.plugin_manager().try_begin_publication()?;
            if let Some(existing) = self.match_existing_create(&params)? {
                return Ok(existing);
            }
            let store = self.definition_store();
            let previous = store.load_agent_definitions_raw()?;
            let mut next = materialize_default(self, previous.clone())?;
            next.push(AgentDefinitionConfig {
                id: params.agent_id.clone(),
                name: params.name,
                enabled: params.enabled,
                description: Some(params.description),
                instructions: params.instructions,
                revision: 1,
                workspace_scope: AgentWorkspaceScope::Agent,
                conversation_session_id: Some(uuid::Uuid::new_v4().to_string()),
                provider: None,
            });
            let plan = self.prepare_definitions(next.clone())?;
            store.save_agent_definitions(&previous, &next)?;
            plan.publish();
            self.read_definition(&params.agent_id)
        })
    }
    fn update(
        &self,
        _context: WorkerEnvironmentContext,
        params: AgentDefinitionUpdateParams,
    ) -> AgentFuture<'_, TalosResult<AgentDefinitionInfo>> {
        Box::pin(async move {
            let mut params = params;
            params.name = params.name.trim().to_owned();
            validate_fields(&params.name, &params.instructions)?;
            let _gate = self
                .plugin_manager()
                .execution_gate()
                .try_read_owned()
                .map_err(|_| busy())?;
            let _publication = self.plugin_manager().try_begin_publication()?;
            let existing = self.read_definition(&params.agent_id)?;
            if existing.system {
                return Err(TalosError::new(
                    ErrorCode::PermissionDenied,
                    "System Agent definitions are read-only.",
                ));
            }
            // Equal retries need no second YAML write after an uncertain coordinated response.
            if existing.name == params.name
                && existing.enabled == params.enabled
                && existing.description == params.description
                && existing.instructions == params.instructions
            {
                return Ok(existing);
            }
            require_revision(&existing, params.expected_definition_revision)?;
            let store = self.definition_store();
            let previous = store.load_agent_definitions_raw()?;
            let mut next = materialize_default(self, previous.clone())?;
            let definition = next
                .iter_mut()
                .find(|definition| definition.id == params.agent_id)
                .ok_or_else(not_found)?;
            if definition.revision != params.expected_definition_revision {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Agent definition changed on disk; reload before retrying.",
                ));
            }
            definition.name = params.name;
            definition.enabled = params.enabled;
            definition.description = Some(params.description);
            definition.instructions = params.instructions;
            definition.revision = existing.definition_revision.checked_add(1).ok_or_else(|| {
                TalosError::new(
                    ErrorCode::Conflict,
                    "Agent definition revision is exhausted.",
                )
            })?;
            let plan = self.prepare_definitions(next.clone())?;
            store.save_agent_definitions(&previous, &next)?;
            plan.publish();
            self.read_definition(&params.agent_id)
        })
    }
    fn delete(
        &self,
        _context: WorkerEnvironmentContext,
        params: AgentDefinitionDeleteParams,
    ) -> AgentFuture<'_, TalosResult<()>> {
        Box::pin(async move {
            let _gate = self
                .plugin_manager()
                .execution_gate()
                .try_read_owned()
                .map_err(|_| busy())?;
            let _publication = self.plugin_manager().try_begin_publication()?;
            let existing = match self.read_definition(&params.agent_id) {
                Ok(existing) => existing,
                Err(error) if error.is_code(ErrorCode::ResourceNotFound) => return Ok(()),
                Err(error) => return Err(error),
            };
            require_revision(&existing, params.expected_definition_revision)?;
            if existing.system {
                return Err(TalosError::new(
                    ErrorCode::PermissionDenied,
                    "System Agents cannot be deleted.",
                ));
            }
            let removed = self
                .definitions
                .read()
                .expect("Worker definitions lock")
                .get(&params.agent_id)
                .cloned()
                .ok_or_else(not_found)?;
            let mut admission = removed
                .admission_gate
                .clone()
                .try_write_owned()
                .map_err(|_| busy())?;
            if self
                .execution_store()
                .has_unfinished_agent_turns(&params.agent_id)
                .await?
            {
                return Err(busy());
            }
            let store = self.definition_store();
            let previous = store.load_agent_definitions_raw()?;
            if previous
                .iter()
                .find(|definition| definition.id == params.agent_id)
                .is_none_or(|definition| definition.revision != params.expected_definition_revision)
            {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Agent definition changed on disk; reload before retrying.",
                ));
            }
            let mut next = previous.clone();
            next.retain(|definition| definition.id != params.agent_id);
            let plan = self.prepare_definitions(next.clone())?;
            store.save_agent_definitions(&previous, &next)?;
            plan.publish();
            *admission = false;
            // Provider resources close after the durable removal. Canonical history and files stay intact.
            removed.shutdown(std::time::Duration::from_secs(5)).await?;
            Ok(())
        })
    }
}

fn materialize_default(
    worker: &WorkerDefinitions,
    mut definitions: Vec<AgentDefinitionConfig>,
) -> TalosResult<Vec<AgentDefinitionConfig>> {
    if definitions.is_empty() {
        let default = worker.read_definition("default")?;
        definitions.push(AgentDefinitionConfig {
            id: default.agent_id,
            name: default.name,
            enabled: default.enabled,
            description: Some(default.description),
            instructions: default.instructions,
            revision: default.definition_revision,
            workspace_scope: AgentWorkspaceScope::User,
            conversation_session_id: None,
            provider: None,
        });
    }
    Ok(definitions)
}
pub(crate) fn info(definition: talos_agent::AgentDefinition) -> AgentDefinitionInfo {
    let provider_kind = match definition.provider {
        AgentProviderConfig::Kernel { .. } => AgentProviderKind::Kernel,
    };
    AgentDefinitionInfo {
        system: is_system_agent(&definition.id),
        agent_id: definition.id,
        conversation_session_id: definition.conversation_session_id,
        name: definition.name,
        enabled: definition.enabled,
        description: definition.description,
        instructions: definition.instructions,
        provider_kind,
        definition_revision: definition.revision,
    }
}
fn is_system_agent(id: &str) -> bool {
    matches!(id, "default" | "system")
}
fn validate_fields(name: &str, instructions: &str) -> TalosResult<()> {
    if name.trim().is_empty() || name.chars().count() > 256 || instructions.len() > 1_048_576 {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Agent name must contain 1-256 characters and instructions must fit within 1 MiB.",
        ));
    }
    Ok(())
}
fn require_revision(existing: &AgentDefinitionInfo, expected: u64) -> TalosResult<()> {
    if existing.definition_revision != expected {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "Agent definition changed; reload before retrying.",
        ));
    }
    Ok(())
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
