//! Stage only the affected runtime. Callers hold the publication lock through
//! the SQLite transaction and publish synchronously once it commits.
use super::*;
use talos_config::Config;

fn binding(params: AgentDefinitionCreateParams, session: String) -> AgentDefinitionConfig {
    AgentDefinitionConfig {
        id: params.agent_id,
        name: params.name,
        enabled: params.enabled,
        description: nonempty_description(params.description),
        workspace_scope: AgentWorkspaceScope::Agent,
        conversation_session_id: Some(session),
        provider: (params.provider_kind != AgentProviderKind::Kernel)
            .then(|| provider_config(params.provider_kind)),
    }
}

impl AgentDefinitions {
    pub async fn load_bindings(
        config: &mut Config,
        store: &talos_store::SqliteExecutionStore,
    ) -> TalosResult<()> {
        config.agent.agents = store
            .agent_definitions()
            .await?
            .into_iter()
            .map(|(params, session)| binding(params, session))
            .collect();
        Ok(())
    }

    pub(crate) async fn begin_change(&self) -> tokio::sync::OwnedMutexGuard<()> {
        self.factory.plugin_manager().begin_publication().await
    }

    fn snapshot(&self) -> Config {
        self.factory
            .config()
            .read()
            .expect("Execution config lock")
            .clone()
    }

    fn replace_routes(&self, runtimes: &[AgentRuntime]) {
        self.target_harnesses.replace(routes(
            &self.providers.read().expect("Execution providers lock"),
            runtimes,
        ));
    }

    pub(crate) fn prepare_create(
        &self,
        mut params: AgentDefinitionCreateParams,
    ) -> TalosResult<(AgentDefinitionInfo, ConfigReloadPlan)> {
        params.name = params.name.trim().to_owned();
        talos_config::validate_agent_id(&params.agent_id)?;
        if is_system_agent(&params.agent_id) {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "System Agent identities are reserved.",
            ));
        }
        validate_fields(&params.name)?;
        if let Some(existing) = self.match_existing_create(&params)? {
            if !existing.provider_available {
                return Err(provider_unavailable());
            }
            return Ok((existing, ConfigReloadPlan::new(|| {})));
        }
        self.require_default_provider(params.provider_kind)?;
        self.prepare_binding(binding(params, uuid::Uuid::new_v4().to_string()))
    }

    pub(super) fn prepare_binding(
        &self,
        entry: AgentDefinitionConfig,
    ) -> TalosResult<(AgentDefinitionInfo, ConfigReloadPlan)> {
        let mut config = self.snapshot();
        config.agent.agents.push(entry.clone());
        let definition = AgentDefinitionLoader::resolve(&config.agent, &entry)?;
        let runtime =
            prepare_agent_with_factory(self.factory.as_ref(), definition.clone(), &config)?;
        let info = definition.info(runtime.available_harness(self, &definition).is_some());
        let manager = self.clone();
        Ok((
            info,
            ConfigReloadPlan::new(move || {
                let mut config = manager
                    .factory
                    .config()
                    .write()
                    .expect("Execution config lock");
                let mut runtimes = manager
                    .definitions
                    .write()
                    .expect("Execution definitions lock");
                config.agent.agents.push(entry);
                runtimes.push(runtime);
                manager.replace_routes(&runtimes);
            }),
        ))
    }

    pub(crate) fn prepare_update(
        &self,
        params: AgentDefinitionUpdateParams,
    ) -> TalosResult<(AgentDefinitionInfo, ConfigReloadPlan)> {
        let name = params.name.trim();
        validate_fields(name)?;
        let existing = self.read_definition(&params.agent_id)?;
        if existing.system {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "System Agent definitions are read-only.",
            ));
        }
        if existing.name == name
            && existing.enabled == params.enabled
            && existing.description == params.description
        {
            return Ok((existing, ConfigReloadPlan::new(|| {})));
        }
        if existing.definition_revision != params.expected_definition_revision {
            return Err(revision_conflict());
        }
        let runtime = self.runtime(&params.agent_id).ok_or_else(not_found)?;
        let mut config = self.snapshot();
        let index = config
            .agent
            .agents
            .iter()
            .position(|d| d.id == params.agent_id)
            .ok_or_else(not_found)?;
        let entry = &mut config.agent.agents[index];
        entry.name = name.to_owned();
        entry.enabled = params.enabled;
        entry.description = nonempty_description(params.description);
        let entry = entry.clone();
        let definition = AgentDefinitionLoader::resolve(&config.agent, &entry)?;
        let update = (runtime.prepare_config)(&config, &definition)?;
        let info = definition.info(runtime.available_harness(self, &definition).is_some());
        let manager = self.clone();
        Ok((
            info,
            ConfigReloadPlan::new(move || {
                let mut config = manager
                    .factory
                    .config()
                    .write()
                    .expect("Execution config lock");
                let runtimes = manager
                    .definitions
                    .write()
                    .expect("Execution definitions lock");
                update.publish();
                *runtime
                    .definition
                    .write()
                    .expect("Execution definition lock") = definition;
                config.agent.agents[index] = entry;
                manager.replace_routes(&runtimes);
            }),
        ))
    }

    pub(crate) async fn prepare_delete(
        &self,
        params: AgentDefinitionDeleteParams,
    ) -> TalosResult<ConfigReloadPlan> {
        if is_system_agent(&params.agent_id) {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "System Agents cannot be deleted.",
            ));
        }
        let Some(removed) = self.runtime(&params.agent_id) else {
            return Ok(ConfigReloadPlan::new(|| {}));
        };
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
        if removed
            .definition
            .read()
            .expect("Execution definition lock")
            .revision
            != params.expected_definition_revision
        {
            return Err(revision_conflict());
        }
        let manager = self.clone();
        Ok(ConfigReloadPlan::new(move || {
            *admission = false;
            manager.remove_runtime(removed);
        }))
    }

    pub(super) fn remove_runtime(&self, removed: AgentRuntime) {
        let mut config = self
            .factory
            .config()
            .write()
            .expect("Execution config lock");
        let mut runtimes = self
            .definitions
            .write()
            .expect("Execution definitions lock");
        config.agent.agents.retain(|d| d.id != removed.agent_id);
        runtimes.retain(|r| r.agent_id != removed.agent_id);
        removed.retired.store(true, Ordering::Release);
        self.replace_routes(&runtimes);
        self.retired.retire(
            removed
                .harness
                .into_iter()
                .map(|h| (Some(removed.agent_id.clone()), h)),
        );
    }

    pub(crate) async fn await_removal(&self, id: &str) -> TalosResult<()> {
        self.retired
            .await_agent(id, std::time::Duration::from_secs(5))
            .await
    }
}
