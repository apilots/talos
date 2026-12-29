//! Stage only the affected runtime. Callers hold the publication lock through
//! the SQLite transaction and publish synchronously once it commits.
use super::*;
use talos_config::Config;

pub(super) fn binding(
    params: AgentDefinitionCreateParams,
    session: String,
    config: &Config,
) -> TalosResult<AgentDefinition> {
    use sha2::{Digest, Sha256};
    talos_config::validate_agent_id(&params.agent_id)?;
    // Hash only persisted fields. Keep the concurrency token lossless in JavaScript.
    let content = serde_json::to_vec(&(&params, &session)).map_err(|error| {
        TalosError::internal_with_source("Encode Agent definition revision.", error)
    })?;
    let hash = Sha256::digest(content);
    let revision =
        u64::from_be_bytes(std::array::from_fn(|index| hash[index])) % ((1 << 53) - 1) + 1;
    Ok(AgentDefinition {
        id: params.agent_id,
        name: params.name,
        enabled: params.enabled,
        description: params.description,
        workspace_scope: AgentWorkspaceScope::Agent,
        conversation_session_id: Some(session),
        revision,
        provider: provider_config(params.provider_kind, config),
    })
}

impl AgentDefinitions {
    pub(crate) async fn begin_change(&self) -> tokio::sync::OwnedMutexGuard<()> {
        self.factory.plugin_manager().begin_publication().await
    }

    pub(super) fn snapshot(&self) -> Config {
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

    pub(in crate::agents) fn matches_create(
        definition: &AgentDefinitionInfo,
        params: &AgentDefinitionCreateParams,
    ) -> bool {
        definition.name == params.name.trim()
            && definition.enabled == params.enabled
            && definition.description == params.description
            && definition.provider_kind == params.provider_kind
    }

    pub(crate) fn prepare_create(
        &self,
        params: AgentDefinitionCreateParams,
    ) -> TalosResult<(AgentDefinitionInfo, ConfigReloadPlan)> {
        // A retried handoff can already have published its new leader.
        if let Some(runtime) = self.runtime(&params.agent_id) {
            let existing = runtime.info(self);
            if Self::matches_create(&existing, &params) {
                return Ok((existing, ConfigReloadPlan::new(|| {})));
            }
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Agent id is already in use.",
            ));
        }
        self.validate_new(&params)?;
        self.prepare_new(params, uuid::Uuid::new_v4().to_string())
    }

    pub(in crate::agents) fn validate_new(
        &self,
        params: &AgentDefinitionCreateParams,
    ) -> TalosResult<()> {
        talos_config::validate_agent_id(&params.agent_id)?;
        if is_system_agent(&params.agent_id) {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "System Agent identities are reserved.",
            ));
        }
        validate_fields(params.name.trim())?;
        self.require_default_provider(params.provider_kind)
    }

    pub(in crate::agents) fn prepare_new(
        &self,
        mut params: AgentDefinitionCreateParams,
        session: String,
    ) -> TalosResult<(AgentDefinitionInfo, ConfigReloadPlan)> {
        params.name = params.name.trim().to_owned();
        let config = self.snapshot();
        let definition = binding(params, session, &config)?;
        self.prepare_binding(definition, &config)
    }

    pub(super) fn prepare_binding(
        &self,
        definition: AgentDefinition,
        config: &Config,
    ) -> TalosResult<(AgentDefinitionInfo, ConfigReloadPlan)> {
        let runtime = prepare_agent_with_factory(self.factory.as_ref(), definition, config)?;
        let info = runtime.info(self);
        let manager = self.clone();
        Ok((
            info,
            ConfigReloadPlan::new(move || {
                let mut runtimes = manager
                    .definitions
                    .write()
                    .expect("Execution definitions lock");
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
        let config = self.snapshot();
        let definition = binding(
            AgentDefinitionCreateParams {
                agent_id: params.agent_id,
                name: name.to_owned(),
                enabled: params.enabled,
                description: params.description,
                provider_kind: existing.provider_kind,
            },
            existing.conversation_session_id.ok_or_else(not_found)?,
            &config,
        )?;
        let update = (runtime.prepare_config)(&config, &definition)?;
        let info = definition.info(runtime.available_harness(self, &definition).is_some());
        Ok((
            info,
            ConfigReloadPlan::new(move || {
                update.publish();
                *runtime
                    .definition
                    .write()
                    .expect("Execution definition lock") = definition;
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
        let mut runtimes = self
            .definitions
            .write()
            .expect("Execution definitions lock");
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
