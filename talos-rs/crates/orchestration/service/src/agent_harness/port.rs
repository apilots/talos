use super::context::{guard_admission, guard_execution};
use super::DefaultAgentHarness;
use agent_protocol::*;
use std::time::Duration;
use talos_agent::{AgentProvider, AgentSession};
use talos_error::{ErrorCode, TalosError};
impl<P: AgentProvider> AgentHarness for DefaultAgentHarness<P> {
    fn capabilities(&self) -> Option<&AgentCapabilities> {
        Some(&self.inner.capabilities)
    }

    fn session_activity(
        &self,
        session: AgentSessionContext,
        action: talos_types::SessionActivityAction,
    ) -> AgentFuture<'_, AgentResult<talos_types::SessionActivityResponse>> {
        Box::pin(async move {
            let _permit = self.execution_permit().await?;
            self.validate_session_context(&session)?;
            let saved = self.saved_session(&session).await?.ok_or_else(|| {
                TalosError::new(
                    ErrorCode::ResourceNotFound,
                    "No admitted Session for this Agent.",
                )
            })?;
            let _replay = if action == talos_types::SessionActivityAction::NativeHistory {
                Some(self.reserve_native_replay(&saved).await?)
            } else {
                None
            };
            let handle = self.session(saved, &self.inner.provider_control).await?;
            handle.session.activity(action).await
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
            self.start_provider().await?;
            let mut catalog = self
                .inner
                .provider
                .model_catalog(&workspace, &self.inner.key, session_id.as_deref(), refresh)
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

    fn form_dream_memory(
        &self,
        params: agent_protocol::DreamMemoryParams,
    ) -> AgentFuture<'_, AgentResult<agent_protocol::DreamMemoryResult>> {
        Box::pin(async move {
            let _guard = self.execution_permit().await?;
            let mut params = params;
            params.session = self.resolve_session(params.session).await?;
            DefaultAgentHarness::form_dream_memory(self, params).await
        })
    }

    fn read_session_execution_state(
        &self,
        session: AgentSessionContext,
    ) -> AgentFuture<'_, AgentResult<Option<SessionExecutionState>>> {
        Box::pin(async move {
            self.validate_session_context(&session)?;
            let saved = self.saved_session(&session).await?;
            let Some(session) = saved else {
                if self.unadmitted_agent_child(&session) {
                    return Ok(None);
                }
                return Ok(Some(SessionExecutionState {
                    history_cursor: Default::default(),
                    active_turn: None,
                    coordinator_id: None,
                    handoff_ready: true,
                }));
            };
            Ok(Some(
                self.inner
                    .execution_store
                    .execution_state(&session)
                    .await?
                    .unwrap_or(SessionExecutionState {
                        history_cursor: Default::default(),
                        active_turn: None,
                        coordinator_id: None,
                        handoff_ready: true,
                    }),
            ))
        })
    }

    fn read_execution_payload(
        &self,
        mut params: AgentExecutionPayloadParams,
    ) -> AgentFuture<'_, AgentResult<AgentExecutionPayloadResult>> {
        Box::pin(async move {
            params.session = self.read_scope(params.session).await?;
            self.inner.execution_store.read_payload(params).await
        })
    }
    fn read_session_events(
        &self,
        mut params: AgentSessionEventsParams,
    ) -> AgentFuture<'_, AgentResult<AgentSessionEventsResult>> {
        Box::pin(async move {
            params.session = self.read_scope(params.session).await?;
            self.inner.execution_store.read_events(params).await
        })
    }
    fn replay_admitted_run(
        &self,
        mut params: AgentRunParams,
    ) -> AgentFuture<'_, AgentResult<Option<AgentRunExecution>>> {
        Box::pin(async move {
            self.resolve_context(&mut params.context).await?;
            match self.admitted_run(&params).await? {
                Some(events) => self.replay(params.context.session, events).await.map(Some),
                None => Ok(None),
            }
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
            let Some(session) = self
                .prepare_idle_maintenance(session, &expected, super::IdleMaintenanceMode::Clear)
                .await?
            else {
                return Ok(());
            };
            let generation = expected.history_generation;
            DefaultAgentHarness::clear_session(self, session.clone()).await?;
            self.inner.execution_store.clear(&session, generation).await
        })
    }
    fn retire_session(
        &self,
        session: AgentSessionContext,
        expected: talos_types::SessionHistoryCursor,
    ) -> AgentFuture<'_, AgentResult<()>> {
        Box::pin(async move {
            let _workspace_guard = self.workspace_guard().await?;
            let Some(session) = self
                .prepare_idle_maintenance(session, &expected, super::IdleMaintenanceMode::Retire)
                .await?
            else {
                return Ok(());
            };
            DefaultAgentHarness::clear_session(self, session.clone()).await?;
            DefaultAgentHarness::close_session(self, session.clone()).await?;
            self.inner.execution_store.retire(&session).await
        })
    }
    fn close_session(
        &self,
        session: AgentSessionContext,
        expected: talos_types::SessionHistoryCursor,
    ) -> AgentFuture<'_, AgentResult<()>> {
        Box::pin(async move {
            let session = self
                .prepare_idle_maintenance(session, &expected, super::IdleMaintenanceMode::Close)
                .await?
                .expect("close does not skip retired or cleared retry");
            DefaultAgentHarness::close_session(self, session).await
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
    fn fork_session_history(
        &self,
        params: agent_protocol::AgentSessionForkParams,
    ) -> AgentFuture<'_, AgentResult<i64>> {
        Box::pin(async move {
            if params.source.bound_agent_id.is_some() {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Fork is available for ordinary Provider Sessions only.",
                ));
            }
            let _admission = self.execution_permit().await?;
            let source = self.resolve_session(params.source).await?;
            let mut target = self.resolve_session(params.target).await?;
            if target.provider_kind != source.provider_kind
                || target.bound_agent_id != source.bound_agent_id
                || target.workspace.user_id != source.workspace.user_id
                || target.workspace.workspace_id != source.workspace.workspace_id
            {
                return Err(talos_error::TalosError::authorization_denied());
            }
            target.definition = source.definition.clone();
            target.workspace = source.workspace.clone();
            let _replay = if self.inner.capabilities.native_sessions {
                Some(self.reserve_native_replay(&source).await?)
            } else {
                None
            };
            let store = &self.inner.execution_store;
            store
                .fork_session_history(&source, &target, &params.at_turn_id, async {
                    if !self.inner.capabilities.native_sessions {
                        return Ok(());
                    }
                    // Native forks inherit the cwd, but a checkout belongs to one Session.
                    if store
                        .worktree_binding(&source.workspace.user_id, &source.session_id)
                        .await?
                        .is_some()
                    {
                        return Err(TalosError::new(
                            ErrorCode::InvalidRequest,
                            "Cannot fork a native Session bound to a managed worktree.",
                        ));
                    }
                    let cached = self
                        .session(source.clone(), &self.inner.provider_control)
                        .await?;
                    cached.session.fork(&target, &params.at_turn_id).await
                })
                .await
        })
    }

    fn read_workspace_memory(
        &self,
        context: AgentSessionContext,
    ) -> AgentFuture<'_, AgentResult<talos_memory::UserWorkspaceMemorySnapshot>> {
        Box::pin(async move {
            self.inner
                .services
                .workspace_memory_reader
                .as_ref()
                .ok_or_else(|| {
                    TalosError::new(
                        ErrorCode::InvalidRequest,
                        "Workspace Memory is unavailable.",
                    )
                })?
                .read(&scope(self.resolve_session(context).await?))
                .await
        })
    }
    fn update_workspace_memory(
        &self,
        context: AgentSessionContext,
        update: talos_memory::UserWorkspaceMemoryUpdate,
    ) -> AgentFuture<'_, AgentResult<talos_memory::UserWorkspaceMemorySnapshot>> {
        Box::pin(async move {
            let memory = self
                .inner
                .services
                .workspace_memory_writer
                .as_ref()
                .ok_or_else(|| {
                    TalosError::new(
                        ErrorCode::InvalidRequest,
                        "Workspace Memory is unavailable.",
                    )
                })?;
            let scope = scope(self.resolve_session(context).await?);
            match update {
                talos_memory::UserWorkspaceMemoryUpdate::CreateEntry { entry } => {
                    memory.create_entry(&scope, entry).await
                }
                talos_memory::UserWorkspaceMemoryUpdate::UpdateEntry { key, update } => {
                    memory.update_entry(&scope, &key, update).await
                }
                talos_memory::UserWorkspaceMemoryUpdate::UpsertEntry { entry } => {
                    memory.upsert_entry(&scope, entry).await
                }
                talos_memory::UserWorkspaceMemoryUpdate::ReplaceEntry { entry } => {
                    memory.replace_entry(&scope, entry).await
                }
                talos_memory::UserWorkspaceMemoryUpdate::RemoveEntry { key } => {
                    memory.remove_entry(&scope, &key).await
                }
                talos_memory::UserWorkspaceMemoryUpdate::ReplaceDocument {
                    content,
                    base_version,
                } => memory.replace_document(&scope, content, base_version).await,
            }
        })
    }
    fn generate_session_title(
        &self,
        mut params: AgentSessionTitleParams,
    ) -> AgentFuture<'_, AgentResult<Option<AgentSessionTitleResult>>> {
        Box::pin(async move {
            params.session = self.resolve_session(params.session).await?;
            let _guard = self.execution_permit().await?;
            match &self.inner.services.generate_title {
                Some(generate) => generate(params).await,
                None => Ok(None),
            }
        })
    }
}

fn scope(context: AgentSessionContext) -> talos_memory::MemoryScope {
    talos_memory::MemoryScope {
        workspace_id: context.workspace.workspace_id,
        user_id: context.workspace.user_id,
        workspace_root: context.workspace.root,
    }
}
