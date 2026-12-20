//! Trusted definition, Workspace and model binding inside the execution Harness.
use super::Harness;
use crate::{AgentContext, AgentProvider, AgentResult, AgentSessionContext};

impl<P: AgentProvider> Harness<P> {
    pub(super) fn provider_defaults(&self) -> Option<talos_config::AgentProviderDefaults> {
        let binding = self.inner.services.binding.as_ref()?;
        let config = binding.config.read().expect("Worker config lock");
        let definition = binding.definition.read().expect("Agent definition lock");
        config
            .agent
            .providers
            .get(&definition.provider_kind())
            .cloned()
    }

    pub(super) async fn resolve_session(
        &self,
        session: AgentSessionContext,
    ) -> AgentResult<AgentSessionContext> {
        if let Some(saved) = self.saved_session(&session).await? {
            return Ok(saved);
        }
        let Some(binding) = &self.inner.services.binding else {
            return Ok(session);
        };
        let config = binding.config.read().expect("Worker config lock");
        let definition = binding.definition.read().expect("Worker definition lock");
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
                "Personal Agent requires its fixed conversation.",
            ));
        }
        bind_session(session, &config, &definition)
    }

    pub(super) async fn saved_session(
        &self,
        session: &AgentSessionContext,
    ) -> AgentResult<Option<AgentSessionContext>> {
        let saved = self
            .inner
            .execution_store
            .session_scope(&session.session_id)
            .await?;
        if saved.as_ref().is_some_and(|saved| {
            saved.agent_id != session.agent_id
                || saved.workspace.workspace_id != session.workspace.workspace_id
                || saved.workspace.user_id != session.workspace.user_id
        }) {
            return Err(talos_error::TalosError::authorization_denied());
        }
        Ok(saved)
    }

    pub(super) async fn maintenance_scope(
        &self,
        session: AgentSessionContext,
    ) -> AgentResult<AgentSessionContext> {
        if let Some(saved) = self.saved_session(&session).await? {
            return Ok(saved);
        }
        // Maintenance can also target a Session that has never admitted a Turn.
        let Some(binding) = &self.inner.services.binding else {
            return Ok(session);
        };
        let config = binding.config.read().expect("Worker config lock");
        let definition = binding.definition.read().expect("Worker definition lock");
        bind_session(session, &config, &definition)
    }

    pub(super) async fn resolve_context(
        &self,
        context: &mut AgentContext,
    ) -> talos_error::TalosResult<()> {
        let personal_agent = self.inner.services.binding.as_ref().is_some_and(|binding| {
            binding
                .definition
                .read()
                .expect("Agent definition lock")
                .conversation_session_id
                .is_some()
        });
        context.session = match &context.tree_identity {
            talos_types::SessionTreeIdentity::Subagent {
                parent,
                tree_root_session_id,
                ..
            } if personal_agent => {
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
                "Personal Agent conversations do not bind a project directory.",
            ));
        }
        let Some(binding) = &self.inner.services.binding else {
            return Ok(());
        };
        if self.inner.capabilities.native_sessions {
            context.model = None;
            return Ok(());
        }
        let config = binding.config.read().expect("Worker config lock poisoned");
        let catalog = talos_types::resolve_model_catalog(&config.llm);
        context.model = Some(context.model_selection.resolve_in_catalog(catalog)?);
        Ok(())
    }
    pub(super) fn unadmitted_personal_child(&self, session: &AgentSessionContext) -> bool {
        self.inner.services.binding.as_ref().is_some_and(|binding| {
            binding
                .definition
                .read()
                .expect("Agent definition lock")
                .conversation_session_id
                .as_deref()
                .is_some_and(|root| root != session.session_id)
        })
    }

    pub(super) async fn execution_permit(&self) -> AgentResult<ExecutionPermit> {
        let execution = match &self.inner.services.execution_gate {
            Some(gate) => Some(gate.clone().read_owned().await),
            None => None,
        };
        let admission = match &self.inner.services.admission_gate {
            Some(gate) => Some(gate.clone().read_owned().await),
            None => None,
        };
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
    ) -> AgentResult<Option<std::sync::RwLockReadGuard<'_, crate::AgentDefinition>>> {
        let Some(binding) = &self.inner.services.binding else {
            return Ok(None);
        };
        let definition = binding.definition.read().expect("Agent definition lock");
        if definition.conversation_session_id.is_some() && !definition.enabled {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::Conflict,
                "This Personal Agent is disabled.",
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
    mut execution: crate::AgentRunExecution,
    guard: ExecutionPermit,
    finish: Option<(
        std::sync::Arc<crate::services::AgentTurnFinalizer>,
        talos_agent_api::AgentTurnRef,
    )>,
) -> crate::AgentRunExecution {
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
    execution.settlement = crate::AgentRunSettlementReceiver::new(receiver);
    execution
}

pub(super) fn guard_admission(
    mut execution: crate::AgentRunExecution,
    guard: Option<talos_fs::FileLock>,
) -> crate::AgentRunExecution {
    let admission = execution.admission;
    execution.admission = crate::AgentAdmission {
        events: admission.events,
        permit: crate::AgentAdmissionPermit::new(async move {
            let result = admission.permit.consume().await;
            drop(guard);
            result
        }),
    };
    execution
}

fn bind_session(
    mut session: AgentSessionContext,
    config: &talos_config::Config,
    definition: &crate::AgentDefinition,
) -> AgentResult<AgentSessionContext> {
    if definition.id != session.agent_id {
        return Err(talos_error::TalosError::authorization_denied());
    }
    session.workspace = config.resolve_scoped_agent_workspace(
        &session.workspace.workspace_id,
        &session.workspace.user_id,
        &session.agent_id,
        definition.workspace_scope,
    )?;
    session.definition = Some(definition.info(/* provider_available */ true));
    Ok(session)
}

#[cfg(test)]
#[path = "context_tests.rs"]
mod tests;
