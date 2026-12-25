//! Trusted definition, Workspace and model binding inside the execution Harness.
use super::DefaultAgentHarness;
use talos_agent::{
    AgentAdmission, AgentAdmissionPermit, AgentContext, AgentDefinition, AgentProvider,
    AgentResult, AgentRunExecution, AgentRunSettlementReceiver, AgentSessionContext,
    AgentTurnFinalizer,
};

impl<P: AgentProvider> DefaultAgentHarness<P> {
    pub(super) fn provider_kind(&self) -> Option<talos_types::AgentProviderKind> {
        match &self.inner.key {
            talos_agent::ProviderInstanceKey::Shared(provider) => Some(*provider),
            talos_agent::ProviderInstanceKey::Agent(_) => self
                .inner
                .services
                .binding
                .as_ref()
                .and_then(|binding| binding.definition.as_ref())
                .map(|definition| {
                    definition
                        .read()
                        .expect("Agent definition lock")
                        .provider_kind()
                })
                .or(self.inner.provider_kind),
        }
    }

    pub(super) fn provider_defaults(&self) -> Option<talos_config::AgentProviderDefaults> {
        let binding = self.inner.services.binding.as_ref()?;
        let config = binding.config.read().expect("Execution config lock");
        let provider_kind = self.provider_kind()?;
        config.agent.providers.get(&provider_kind).cloned()
    }

    pub(super) async fn resolve_session(
        &self,
        session: AgentSessionContext,
    ) -> AgentResult<AgentSessionContext> {
        self.validate_session_context(&session)?;
        if let Some(saved) = self.saved_session(&session).await? {
            return Ok(saved);
        }
        let Some(binding) = &self.inner.services.binding else {
            return Ok(session);
        };
        let config = binding.config.read().expect("Execution config lock");
        match &session.bound_agent_id {
            None => bind_provider_session(session, &config),
            Some(_) => {
                let Some(definition_lock) = &binding.definition else {
                    return Err(talos_error::TalosError::internal(
                        "Agent Harness is missing definition binding",
                    ));
                };
                let definition = definition_lock.read().expect("Execution definition lock");
                if !definition.enabled {
                    return Err(talos_error::TalosError::new(
                        talos_error::ErrorCode::Conflict,
                        "This Agent is disabled for new Sessions.",
                    ));
                }
                if definition
                    .conversation_session_id
                    .as_deref()
                    .is_some_and(|id| id != session.session_id)
                {
                    return Err(talos_error::TalosError::new(
                        talos_error::ErrorCode::InvalidRequest,
                        "Agent requires its fixed conversation.",
                    ));
                }
                bind_agent_session(session, &config, &definition)
            }
        }
    }

    pub(super) async fn saved_session(
        &self,
        session: &AgentSessionContext,
    ) -> AgentResult<Option<AgentSessionContext>> {
        self.inner.execution_store.saved_session(session).await
    }

    pub(super) async fn maintenance_scope(
        &self,
        session: AgentSessionContext,
    ) -> AgentResult<AgentSessionContext> {
        self.validate_session_context(&session)?;
        if let Some(saved) = self.saved_session(&session).await? {
            return Ok(saved);
        }
        // Maintenance can also target a Session that has never admitted a Turn.
        let Some(binding) = &self.inner.services.binding else {
            return Ok(session);
        };
        let config = binding.config.read().expect("Execution config lock");
        match &session.bound_agent_id {
            None => bind_provider_session(session, &config),
            Some(_) => {
                let Some(definition_lock) = &binding.definition else {
                    return Err(talos_error::TalosError::internal(
                        "Agent Harness is missing definition binding",
                    ));
                };
                let definition = definition_lock.read().expect("Execution definition lock");
                bind_agent_session(session, &config, &definition)
            }
        }
    }

    pub(super) async fn resolve_context(
        &self,
        context: &mut AgentContext,
    ) -> talos_error::TalosResult<()> {
        let bound_agent = self.inner.services.binding.as_ref().is_some_and(|binding| {
            binding.definition.as_ref().is_some_and(|definition| {
                definition
                    .read()
                    .expect("Agent definition lock")
                    .conversation_session_id
                    .is_some()
            })
        });
        context.session = match &context.tree_identity {
            talos_types::SessionTreeIdentity::Subagent {
                parent,
                tree_root_session_id,
                ..
            } if bound_agent => {
                // Service owns tree identity; children inherit the admitted parent's binding.
                if context.session.session_id == *tree_root_session_id
                    || context.session.session_id == parent.session_id
                {
                    return Err(talos_error::TalosError::authorization_denied());
                }
                let scope = if let Some(saved) = self.saved_session(&context.session).await? {
                    saved
                } else {
                    let parent_scope = AgentSessionContext {
                        session_id: parent.session_id.clone(),
                        ..context.session.clone()
                    };
                    self.saved_session(&parent_scope)
                        .await?
                        .ok_or_else(talos_error::TalosError::authorization_denied)?
                };
                if scope
                    .definition
                    .as_ref()
                    .and_then(|definition| definition.conversation_session_id.as_ref())
                    != Some(tree_root_session_id)
                {
                    return Err(talos_error::TalosError::authorization_denied());
                }
                AgentSessionContext {
                    session_id: context.session.session_id.clone(),
                    ..scope
                }
            }
            _ => self.resolve_session(context.session.clone()).await?,
        };
        if context
            .session
            .definition
            .as_ref()
            .and_then(|definition| definition.conversation_session_id.as_ref())
            .is_some()
            && (context.project_id.is_some() || context.working_directory.is_some())
        {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Agent conversations do not bind a project directory.",
            ));
        }
        let Some(binding) = &self.inner.services.binding else {
            return Ok(());
        };
        if self.inner.capabilities.native_sessions {
            context.model = None;
            return Ok(());
        }
        let config = binding
            .config
            .read()
            .expect("Execution config lock poisoned");
        let catalog = talos_types::resolve_model_catalog(&config.llm);
        context.model = Some(context.model_selection.resolve_in_catalog(catalog)?);
        Ok(())
    }
    pub(super) fn unadmitted_agent_child(&self, session: &AgentSessionContext) -> bool {
        self.inner.services.binding.as_ref().is_some_and(|binding| {
            binding.definition.as_ref().is_some_and(|definition| {
                definition
                    .read()
                    .expect("Agent definition lock")
                    .conversation_session_id
                    .as_deref()
                    .is_some_and(|root| root != session.session_id)
            })
        })
    }

    pub(super) fn ensure_not_retired(&self) -> AgentResult<()> {
        if self
            .inner
            .services
            .retired
            .as_ref()
            .is_some_and(|retired| retired.load(std::sync::atomic::Ordering::Acquire))
        {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::ResourceNotFound,
                "This Agent definition has been removed.",
            ));
        }
        Ok(())
    }

    pub(super) async fn execution_permit(&self) -> AgentResult<ExecutionPermit> {
        self.ensure_not_retired()?;
        if !self
            .inner
            .accepting
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::InternalError,
                "Agent Harness is shutting down",
            ));
        }
        let execution = match &self.inner.services.execution_gate {
            Some(gate) => Some(gate.clone().read_owned().await),
            None => None,
        };
        let admission = match &self.inner.services.admission_gate {
            Some(gate) => Some(gate.clone().read_owned().await),
            None => None,
        };
        self.ensure_not_retired()?;
        if !self
            .inner
            .accepting
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::InternalError,
                "Agent Harness is shutting down",
            ));
        }
        if admission.as_ref().is_some_and(|gate| !**gate) {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::ResourceNotFound,
                "This Agent definition has been removed.",
            ));
        }
        Ok((execution, admission))
    }

    pub(super) fn enabled_definition(
        &self,
    ) -> AgentResult<Option<std::sync::RwLockReadGuard<'_, AgentDefinition>>> {
        let Some(binding) = &self.inner.services.binding else {
            return Ok(None);
        };
        let Some(definition) = &binding.definition else {
            return Ok(None);
        };
        let definition = definition.read().expect("Agent definition lock");
        if definition.conversation_session_id.is_some() && !definition.enabled {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::Conflict,
                "This Agent is disabled.",
            ));
        }
        Ok(Some(definition))
    }

    pub(super) async fn prepare_execution_workspace(
        &self,
        context: &mut AgentContext,
    ) -> AgentResult<Option<talos_fs::FileLock>> {
        let guard = self.workspace_guard().await?;
        self.resolve_context(context).await?;
        if let Some(prepare) = &self.inner.services.prepare_workspace {
            prepare(context.clone()).await?;
        }
        Ok(guard)
    }

    pub(super) async fn workspace_guard(&self) -> AgentResult<Option<talos_fs::FileLock>> {
        match &self.inner.services.workspace_lock {
            Some(lock) => lock().await.map(Some),
            None => Ok(None),
        }
    }
}

type ExecutionPermit = (
    Option<tokio::sync::OwnedRwLockReadGuard<()>>,
    Option<tokio::sync::OwnedRwLockReadGuard<bool>>,
);

pub(super) fn guard_execution(
    mut execution: AgentRunExecution,
    guard: ExecutionPermit,
    finish: Option<(
        std::sync::Arc<AgentTurnFinalizer>,
        talos_agent_api::AgentTurnRef,
    )>,
) -> AgentRunExecution {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let settlement = execution.settlement;
    tokio::spawn(async move {
        let result = settlement.recv().await;
        if let Some((finish, identity)) = finish {
            finish(identity);
        }
        drop(guard);
        let _ = sender.send(result);
    });
    execution.settlement = AgentRunSettlementReceiver::new(receiver);
    execution
}

pub(super) fn guard_admission(
    mut execution: AgentRunExecution,
    guard: impl Send + 'static,
) -> AgentRunExecution {
    let admission = execution.admission;
    execution.admission = AgentAdmission {
        events: admission.events,
        permit: AgentAdmissionPermit::new(async move {
            let result = admission.permit.consume().await;
            drop(guard);
            result
        }),
    };
    execution
}

fn bind_provider_session(
    mut session: AgentSessionContext,
    config: &talos_config::Config,
) -> AgentResult<AgentSessionContext> {
    session.workspace =
        config.resolve_workspace(&session.workspace.workspace_id, &session.workspace.user_id)?;
    session.definition = None;
    Ok(session)
}

fn bind_agent_session(
    mut session: AgentSessionContext,
    config: &talos_config::Config,
    definition: &AgentDefinition,
) -> AgentResult<AgentSessionContext> {
    if session.bound_agent_id.as_deref() != Some(definition.id.as_str()) {
        return Err(talos_error::TalosError::authorization_denied());
    }
    session.workspace = config.resolve_scoped_agent_workspace(
        &session.workspace.workspace_id,
        &session.workspace.user_id,
        &definition.id,
        definition.workspace_scope,
    )?;
    session.definition = Some(definition.info(/* provider_available */ true));
    Ok(session)
}

#[cfg(test)]
#[path = "context_tests.rs"]
mod tests;
