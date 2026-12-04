//! Durable personal Agent definitions and publication through existing Worker owners.
use agent_protocol::*;
use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use talos_agent::{AgentDefinition, AgentDefinitionLoader};
use talos_config::{
    AgentDefinitionConfig, AgentProviderConfig, AgentWorkspaceScope, YamlConfigStore,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_service::ConfigReloadPlan;
use talos_types::{AgentDefinitionInfo, AgentProviderKind};

#[derive(Clone)]
struct DefinitionRuntime {
    agent_id: String,
    harness: Arc<crate::harness::WorkerHarness>,
}

#[derive(Clone)]
pub(crate) struct WorkerDefinitions {
    factory: crate::definition_factory::DefinitionFactory,
    definitions: Arc<RwLock<Vec<DefinitionRuntime>>>,
    execution_boundary: std::sync::Weak<std::sync::Mutex<Option<crate::rpc_host::WorkerBoundary>>>,
    deployment_changes: tokio::sync::watch::Sender<()>,
}

impl crate::TalosWorker {
    pub(crate) fn agent_definitions(&self) -> WorkerDefinitions {
        self.agents.clone()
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
        let config = factory.config.read().expect("Worker config lock").clone();
        let definitions = AgentDefinitionLoader::load(&config.agent)?
            .into_iter()
            .map(|definition| {
                Ok(DefinitionRuntime {
                    agent_id: definition.id.clone(),
                    harness: factory.prepare(definition, &config)?,
                })
            })
            .collect::<TalosResult<Vec<_>>>()?;
        let (deployment_changes, _) = tokio::sync::watch::channel(());
        Ok(Self {
            factory,
            definitions: Arc::new(RwLock::new(definitions)),
            execution_boundary: boundary,
            deployment_changes,
        })
    }

    fn updates(&self) -> tokio::sync::watch::Receiver<()> {
        self.deployment_changes.subscribe()
    }

    pub(crate) fn harnesses(&self) -> Vec<(String, Arc<dyn AgentHarness>)> {
        routes(&self.definitions.read().expect("Worker definitions lock"))
    }

    fn definition_observations(&self) -> Vec<AgentDefinitionObservation> {
        self.definitions
            .read()
            .expect("Worker definitions lock")
            .iter()
            .map(|runtime| {
                let definition = runtime
                    .harness
                    .definition
                    .read()
                    .expect("Worker definition lock");
                AgentDefinitionObservation {
                    system: is_system_agent(&definition.id),
                    agent_id: definition.id.clone(),
                    conversation_session_id: definition.conversation_session_id.clone(),
                    name: definition.name.clone(),
                    enabled: definition.enabled,
                    provider_kind: provider_kind(&definition),
                    definition_revision: definition.revision,
                }
            })
            .collect()
    }

    fn definition_store(&self) -> YamlConfigStore {
        let config = self.factory.config.read().expect("Worker config lock");
        YamlConfigStore::with_env_path(config.source_path(), config.talos_paths().env_file)
    }

    fn harness(&self, id: &str) -> Option<Arc<crate::harness::WorkerHarness>> {
        self.definitions
            .read()
            .expect("Worker definitions lock")
            .iter()
            .find(|runtime| runtime.agent_id == id)
            .map(|runtime| runtime.harness.clone())
    }

    fn read_definition(&self, id: &str) -> TalosResult<AgentDefinitionInfo> {
        let harness = self.harness(id).ok_or_else(not_found)?;
        let definition = harness.definition.read().expect("Worker definition lock");
        Ok(info(&definition))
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
        let boundary = self.execution_boundary.upgrade().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Worker definition owner is no longer available.",
            )
        })?;
        let definitions = AgentDefinitionLoader::load(&candidate.agent)?;
        let mut current = self
            .definitions
            .read()
            .expect("Worker definitions lock")
            .iter()
            .map(|runtime| (runtime.agent_id.clone(), runtime.clone()))
            .collect::<HashMap<_, _>>();
        let mut prepared = Vec::with_capacity(definitions.len());
        let mut kernel_updates = Vec::new();
        for definition in definitions {
            // Disabled definitions retain exact Session routes, including after restart.
            let runtime = match current.remove(&definition.id) {
                Some(runtime) => {
                    let kernel = crate::definition_factory::kernel_config(&candidate, &definition)?;
                    kernel_updates.push((runtime.harness.clone(), kernel, definition));
                    runtime
                }
                None => DefinitionRuntime {
                    agent_id: definition.id.clone(),
                    harness: self.factory.prepare(definition, &candidate)?,
                },
            };
            prepared.push(runtime);
        }
        let worker = self.clone();
        Ok(ConfigReloadPlan::new(move || {
            let harnesses = {
                let mut config = config.write().expect("Worker config lock");
                let mut runtimes = worker.definitions.write().expect("Worker definitions lock");
                for (harness, kernel, definition) in kernel_updates {
                    harness.kernel.reload_kernel_config(kernel);
                    *harness.definition.write().expect("Worker definition lock") = definition;
                }
                *config = candidate;
                *runtimes = prepared;
                routes(&runtimes)
            };
            if let Some(boundary) = boundary.lock().expect("Worker boundary lock").as_ref() {
                boundary.host.adapter().replace_harnesses(harnesses);
            }
            worker.deployment_changes.send_replace(());
        }))
    }
}

impl WorkerAgentDefinitions for WorkerDefinitions {
    fn list(
        &self,
        _context: WorkerEnvironmentContext,
        _params: AgentDefinitionListParams,
    ) -> AgentFuture<'_, TalosResult<AgentDefinitionListResult>> {
        Box::pin(async move {
            let _publication = self.factory.plugin_manager.begin_publication().await;
            Ok(AgentDefinitionListResult {
                data: self.definition_observations(),
            })
        })
    }
    fn read(
        &self,
        _context: WorkerEnvironmentContext,
        params: AgentDefinitionReadParams,
    ) -> AgentFuture<'_, TalosResult<AgentDefinitionInfo>> {
        Box::pin(async move {
            let _publication = self.factory.plugin_manager.begin_publication().await;
            self.read_definition(&params.agent_id)
        })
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
            let _publication = self.factory.plugin_manager.begin_publication().await;
            let store = self.definition_store();
            let previous = store.load_agent_definitions_raw()?;
            let resolved = self.resolve_definitions(&previous)?;
            if let Some(existing) = self.match_existing_create(&params)? {
                definition_index(&resolved, &params.agent_id, existing.definition_revision)?;
                return Ok(existing);
            }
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
                instructions: params.instructions,
                revision: 0,
                workspace_scope: AgentWorkspaceScope::Agent,
                conversation_session_id: Some(uuid::Uuid::new_v4().to_string()),
                provider: match params.provider_kind {
                    AgentProviderKind::Kernel => None,
                },
            };
            next.push(definition);
            let plan = self.prepare_definitions(&next)?;
            store.save_agent_definition(&previous, previous.len(), next.last())?;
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
                && existing.instructions == params.instructions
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
            if existing.instructions != params.instructions {
                definition.instructions = params.instructions;
            }
            let plan = self.prepare_definitions(&next)?;
            store.save_agent_definition(&previous, index, next.get(index))?;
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
            let publication = self.factory.plugin_manager.begin_publication().await;
            let Some(removed) = self.harness(&params.agent_id) else {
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
            removed.shutdown(std::time::Duration::from_secs(5)).await?;
            Ok(())
        })
    }
}

fn routes(runtimes: &[DefinitionRuntime]) -> Vec<(String, Arc<dyn AgentHarness>)> {
    let mut routes = runtimes
        .iter()
        .map(|runtime| {
            let disabled = !runtime
                .harness
                .definition
                .read()
                .expect("Worker definition lock")
                .enabled;
            (
                disabled,
                (
                    runtime.agent_id.clone(),
                    runtime.harness.clone() as Arc<dyn AgentHarness>,
                ),
            )
        })
        .collect::<Vec<_>>();
    routes.sort_by_key(|(disabled, _)| *disabled);
    routes.into_iter().map(|(_, route)| route).collect()
}

pub(crate) fn info(definition: &AgentDefinition) -> AgentDefinitionInfo {
    AgentDefinitionInfo {
        system: is_system_agent(&definition.id),
        agent_id: definition.id.clone(),
        conversation_session_id: definition.conversation_session_id.clone(),
        name: definition.name.clone(),
        enabled: definition.enabled,
        description: definition.description.clone(),
        instructions: definition.instructions.clone(),
        provider_kind: provider_kind(definition),
        definition_revision: definition.revision,
    }
}
fn provider_kind(definition: &AgentDefinition) -> AgentProviderKind {
    match definition.provider {
        AgentProviderConfig::Kernel { .. } => AgentProviderKind::Kernel,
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
