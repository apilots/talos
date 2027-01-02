use super::context::{guard_admission, guard_execution};
use super::DefaultAgentHarness;
use crate::{session_gate::replaying_cleanup, SessionMaintenance};
use agent_protocol::*;
use std::time::Duration;
use talos_agent::{AgentProvider, AgentSession};
use talos_error::{ErrorCode, TalosError};
impl<P: AgentProvider> AgentHarness for DefaultAgentHarness<P> {
    fn capabilities(&self) -> &AgentCapabilities {
        &self.inner.capabilities
    }

    fn session_activity(
        &self,
        session: AgentSessionContext,
        action: talos_types::SessionActivityAction,
    ) -> AgentFuture<'_, AgentResult<talos_types::SessionActivityResponse>> {
        Box::pin(async move {
            let _permit = self.execution_permit().await?;
            self.validate_session_context(&session)?;
            if !self.inner.capabilities.native_sessions {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "This Provider has no native Session activity.",
                ));
            }
            let saved = self.saved_session(&session).await?.ok_or_else(|| {
                TalosError::new(
                    ErrorCode::ResourceNotFound,
                    "No admitted Session for this Agent.",
                )
            })?;
            let replay = if action == talos_types::SessionActivityAction::NativeHistory {
                Some(self.reserve_native_replay(&saved).await?)
            } else {
                None
            };
            let owner_invocation_id = replay.as_ref().map(|replay| replay.invocation_id);
            let handle = self
                .session(saved, &self.inner.provider_control, owner_invocation_id)
                .await?;
            handle.session.activity(action).await?.ok_or_else(|| {
                TalosError::new(
                    ErrorCode::InvalidRequest,
                    "This Provider has no native Session activity.",
                )
            })
        })
    }

    fn provider_accounts(
        &self,
        workspace: talos_config::EffectiveWorkspace,
        refresh: bool,
    ) -> AgentFuture<'_, AgentResult<talos_types::AgentProviderAccountStatusResponse>> {
        Box::pin(async move {
            let _permit = self.execution_permit().await?;
            self.enabled_definition()?;
            let kind = self
                .provider_kind()
                .ok_or_else(|| TalosError::internal("Missing Provider kind"))?;
            if !self.inner.capabilities.native_sessions {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "This Provider does not expose ACP accounts.",
                ));
            }
            self.start_provider().await?;
            self.inner
                .provider
                .provider_accounts(&workspace, kind, refresh)
                .await
        })
    }

    fn model_catalog(
        &self,
        workspace: talos_config::EffectiveWorkspace,
        refresh: bool,
    ) -> AgentFuture<'_, AgentResult<Option<talos_types::ModelListResponse>>> {
        Box::pin(async move {
            let _permit = self.execution_permit().await?;
            if !self.inner.capabilities.native_sessions {
                let Some(binding) = &self.inner.services.binding else {
                    return Ok(None);
                };
                let config = binding.config.read().expect("Execution config lock");
                return talos_types::ModelListResponse::configured(
                    &config,
                    self.inner.provider.default_permission_mode(),
                )
                .map(Some);
            }
            let session_id = self
                .enabled_definition()?
                .and_then(|definition| definition.conversation_session_id.clone());
            let provider_kind = self.provider_kind().ok_or_else(|| {
                talos_error::TalosError::internal("Agent Harness is missing Provider kind")
            })?;
            let bound_agent_id = match &self.inner.key {
                talos_agent::ProviderInstanceKey::Shared(_) => None,
                talos_agent::ProviderInstanceKey::Agent(agent_id) => Some(agent_id.as_str()),
            };
            self.start_provider().await?;
            let cached = session_id.as_ref().and_then(|id| {
                let key = super::SessionCacheKey {
                    owner_user_id: workspace.user_id.clone(),
                    workspace_root: workspace.root.clone(),
                    session_id: id.clone(),
                };
                self.inner
                    .sessions
                    .get(&key)
                    .filter(|s| s.context.workspace == workspace)
                    .map(|s| s.session.clone())
            });
            let mut catalog = self
                .inner
                .provider
                .model_catalog(
                    &workspace,
                    provider_kind,
                    bound_agent_id,
                    session_id.as_deref(),
                    cached.as_deref(),
                    refresh,
                )
                .await?;
            if let (Some(catalog), Some(defaults)) = (&mut catalog, self.provider_defaults()) {
                if let Some(mut selection) =
                    talos_types::ModelSelection::from_provider_defaults(&defaults)
                {
                    selection.agent_options = catalog.default_model_selection.agent_options.take();
                    catalog.default_model_selection = selection;
                }
                if let Some(mode) = &defaults.permission_mode {
                    catalog.default_permission_mode = Some(mode.into());
                }
            }
            Ok(catalog)
        })
    }

    fn prefetch_model_catalog(
        &self,
        workspace: talos_config::EffectiveWorkspace,
    ) -> AgentFuture<'_, AgentResult<()>> {
        Box::pin(async move {
            let _permit = self.execution_permit().await?;
            if !self.inner.capabilities.native_sessions
                || !matches!(self.inner.key, talos_agent::ProviderInstanceKey::Shared(_))
            {
                return Ok(());
            }
            self.start_provider().await?;
            self.inner.provider.prefetch_model_catalog(&workspace).await
        })
    }

    fn prewarm_standard_session(
        &self,
        workspace: talos_config::EffectiveWorkspace,
    ) -> AgentFuture<'_, AgentResult<()>> {
        Box::pin(async move {
            let _permit = self.execution_permit().await?;
            if !self.inner.capabilities.native_sessions
                || !matches!(self.inner.key, talos_agent::ProviderInstanceKey::Shared(_))
            {
                return Ok(());
            }
            self.start_provider().await?;
            self.inner
                .provider
                .prewarm_standard_session(&workspace)
                .await
        })
    }

    fn discard_prewarm_standard_session(
        &self,
        workspace: talos_config::EffectiveWorkspace,
    ) -> AgentFuture<'_, ()> {
        Box::pin(async move {
            let Ok(_permit) = self.execution_permit().await else {
                return;
            };
            if !self.inner.capabilities.native_sessions
                || !matches!(self.inner.key, talos_agent::ProviderInstanceKey::Shared(_))
            {
                return;
            }
            self.inner
                .provider
                .discard_prewarm_standard_session(&workspace)
                .await;
        })
    }

    fn form_session_memory(
        &self,
        session: AgentSessionContext,
        observe: MemoryUsageObserver,
        cancellation: tokio_util::sync::CancellationToken,
    ) -> AgentFuture<'_, AgentResult<Option<u64>>> {
        Box::pin(async move {
            let _guard = self.execution_permit().await?;
            if !self.inner.capabilities.dream_memory {
                return Ok(None);
            }
            let session = self.resolve_session(session).await?;
            DefaultAgentHarness::run_session_memory(self, session, observe, cancellation).await
        })
    }
    fn start(&self, mut params: AgentRunParams) -> AgentFuture<'_, AgentResult<AgentRunExecution>> {
        Box::pin(async move {
            let guard = self.execution_permit().await?;
            self.enabled_definition()?;
            let workspace_guard = self
                .prepare_execution_workspace(&mut params.context)
                .await?;
            let finish = self
                .inner
                .services
                .finish_turn
                .clone()
                .map(|finish| (finish, params.context.identity()));
            match DefaultAgentHarness::start(self, params).await {
                Ok(execution) => Ok(guard_execution(
                    guard_admission(execution, workspace_guard),
                    guard,
                    finish,
                )),
                Err(error) => {
                    if let Some((finish, identity)) = finish {
                        finish(identity);
                    }
                    Err(error)
                }
            }
        })
    }
    fn submit_input(
        &self,
        params: AgentInputParams,
    ) -> AgentFuture<'_, AgentResult<AgentAdmission>> {
        Box::pin(DefaultAgentHarness::submit_input(self, params))
    }
    fn pending_reports(
        &self,
        identity: &talos_agent_api::AgentTurnRef,
    ) -> Option<tokio::sync::watch::Receiver<usize>> {
        let invocation = self.running_invocation(identity).ok()?;
        Some(invocation.input.pending_reports())
    }
    fn compact_session(
        &self,
        mut context: AgentContext,
    ) -> AgentFuture<'_, AgentResult<AgentRunExecution>> {
        Box::pin(async move {
            let guard = self.execution_permit().await?;
            let workspace_guard = self.prepare_execution_workspace(&mut context).await?;
            let execution = DefaultAgentHarness::compact_session(self, context).await?;
            // Once admitted, the journal and session reservation protect compaction.
            Ok(guard_admission(execution, (workspace_guard, guard)))
        })
    }
    fn interrupt(
        &self,
        params: AgentInterruptParams,
    ) -> AgentFuture<'_, AgentResult<talos_agent_api::AgentInterruptOutcome>> {
        Box::pin(DefaultAgentHarness::interrupt(self, params))
    }
    fn clear_session(
        &self,
        session: AgentSessionContext,
        expected: talos_types::SessionHistoryCursor,
    ) -> AgentFuture<'_, AgentResult<()>> {
        Box::pin(async move {
            self.ensure_not_retired()?;
            let Some(session) = self
                .prepare_idle_maintenance(session, &expected, super::IdleMaintenanceMode::Clear)
                .await?
            else {
                return Ok(());
            };
            let generation = expected.history_generation;
            if !replaying_cleanup(&session, SessionMaintenance::Clear, &expected)? {
                DefaultAgentHarness::clear_session(self, session.clone()).await?;
            }
            self.inner.execution_store.clear(&session, generation).await
        })
    }
    fn close_session(
        &self,
        session: AgentSessionContext,
        expected: talos_types::SessionHistoryCursor,
    ) -> AgentFuture<'_, AgentResult<()>> {
        Box::pin(async move {
            self.ensure_not_retired()?;
            let Some(session) = self
                .prepare_idle_maintenance(session, &expected, super::IdleMaintenanceMode::Close)
                .await?
            else {
                return Ok(());
            };
            DefaultAgentHarness::close_session(self, session).await
        })
    }
    fn retire_session(
        &self,
        session: AgentSessionContext,
        expected: talos_types::SessionHistoryCursor,
    ) -> AgentFuture<'_, AgentResult<()>> {
        Box::pin(async move {
            self.ensure_not_retired()?;
            let _workspace_guard = self.workspace_guard().await?;
            let Some(session) = self
                .prepare_idle_maintenance(session, &expected, super::IdleMaintenanceMode::Retire)
                .await?
            else {
                return Ok(());
            };
            if !replaying_cleanup(&session, SessionMaintenance::Retire, &expected)? {
                DefaultAgentHarness::clear_session(self, session.clone()).await?;
                DefaultAgentHarness::close_session(self, session.clone()).await?;
            }
            self.inner.execution_store.retire(&session).await
        })
    }
    fn stop_execution(&self, timeout: Duration) -> AgentFuture<'_, AgentResult<()>> {
        Box::pin(DefaultAgentHarness::stop_execution(self, timeout))
    }
    fn drain(&self, timeout: Duration) -> AgentFuture<'_, AgentResult<()>> {
        Box::pin(DefaultAgentHarness::drain(self, timeout))
    }
    fn shutdown(&self, timeout: Duration) -> AgentFuture<'_, AgentResult<()>> {
        Box::pin(DefaultAgentHarness::shutdown(self, timeout))
    }
    fn relocate_native_session(
        &self,
        session: AgentSessionContext,
        placement: acp_binding::NativePlacement,
    ) -> AgentFuture<'_, AgentResult<Option<acp_binding::NativeMove>>> {
        Box::pin(async move {
            let _permit = self.execution_permit().await?;
            let session = self.resolve_session(session).await?;
            let replay = self.reserve_replay_operation(&session)?;
            let cached = self
                .session(
                    session,
                    &self.inner.provider_control,
                    Some(replay.invocation_id),
                )
                .await?;
            cached.session.relocate(placement).await
        })
    }

    fn fork_native_session(
        &self,
        source: AgentSessionContext,
        target: AgentSessionContext,
        at_turn_id: String,
    ) -> AgentFuture<'_, AgentResult<()>> {
        Box::pin(async move {
            let _admission = self.execution_permit().await?;
            if !self.inner.capabilities.native_sessions {
                return Ok(());
            }
            let source = self.resolve_session(source).await?;
            let mut target = self.resolve_session(target).await?;
            if target.provider_kind != source.provider_kind
                || target.bound_agent_id != source.bound_agent_id
                || target.workspace.user_id != source.workspace.user_id
                || target.workspace.workspace_id != source.workspace.workspace_id
            {
                return Err(TalosError::authorization_denied());
            }
            target.definition = source.definition.clone();
            target.workspace = source.workspace.clone();
            let replay = self.reserve_replay_operation(&source)?;
            let cached = self
                .session(
                    source,
                    &self.inner.provider_control,
                    Some(replay.invocation_id),
                )
                .await?;
            if !cached.session.fork(&target, &at_turn_id).await? {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "This Provider does not support native Session forks.",
                ));
            }
            Ok(())
        })
    }

    fn native_session_title(
        &self,
        session: AgentSessionContext,
    ) -> AgentFuture<'_, AgentResult<Option<String>>> {
        Box::pin(async move {
            let _guard = self.execution_permit().await?;
            if !self.inner.capabilities.native_sessions {
                return Ok(None);
            }
            let session = self.resolve_session(session).await?;
            let cached = self
                .inner
                .sessions
                .get(&super::SessionCacheKey::from(&session))
                .filter(|s| s.context == session)
                .map(|s| s.session.clone());
            match cached {
                Some(handle) => handle.native_session_title().await,
                None => Ok(None),
            }
        })
    }
}
