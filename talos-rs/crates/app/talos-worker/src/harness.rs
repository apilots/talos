use agent_protocol::*;
use std::sync::Arc;
use std::time::Duration;
use talos_memory::{MemoryScope, UserWorkspaceMemoryUpdate};
use talos_service::UserWorkspaceMemoryService;

/// Adds execution-node Workspace access to the original execution Harness.
/// Both embedded and standalone hosts construct this same adapter.
pub(crate) struct WorkerHarness {
    pub definition: std::sync::RwLock<talos_agent::AgentDefinition>,
    // Dream Memory formation and Kernel config publication are Provider operations.
    pub kernel: talos_agent_provider_kernel::KernelAgentProvider,
    pub execution: Arc<dyn AgentHarness>,
    pub config: Arc<std::sync::RwLock<talos_config::Config>>,
    pub execution_gate: Arc<tokio::sync::RwLock<()>>,
    pub admission_gate: Arc<tokio::sync::RwLock<bool>>,
    pub model_router: Arc<dyn talos_llm_provider::LlmProviderRouter>,
    pub history: Arc<talos_store::execution::WorkerExecutionStore>,
    pub worktrees: Arc<talos_service::WorkerWorktreeService>,
    pub title_requests: NodeAdmissionGates,
    pub workspace_memory: Arc<UserWorkspaceMemoryService>,
    pub browser: Arc<talos_browser::BrowserRuntime>,
}

impl WorkerHarness {
    async fn execution_permit(
        &self,
    ) -> AgentResult<(
        tokio::sync::OwnedRwLockReadGuard<()>,
        tokio::sync::OwnedRwLockReadGuard<bool>,
    )> {
        let execution = self.execution_gate.clone().read_owned().await;
        let admission = self.admission_gate.clone().read_owned().await;
        if !*admission {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::ResourceNotFound,
                "This Agent definition has been removed.",
            ));
        }
        Ok((execution, admission))
    }

    pub(super) async fn resolve_session(
        &self,
        session: AgentSessionContext,
    ) -> AgentResult<AgentSessionContext> {
        if let Some(saved) = self.saved_session(&session).await? {
            return Ok(saved);
        }
        let config = self.config.read().expect("Worker config lock");
        let definition = self.definition.read().expect("Worker definition lock");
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

    async fn saved_session(
        &self,
        session: &AgentSessionContext,
    ) -> AgentResult<Option<AgentSessionContext>> {
        let saved = self.history.session_scope(&session.session_id).await?;
        if saved.as_ref().is_some_and(|saved| {
            saved.agent_id != session.agent_id
                || saved.workspace.workspace_id != session.workspace.workspace_id
                || saved.workspace.user_id != session.workspace.user_id
        }) {
            return Err(talos_error::TalosError::authorization_denied());
        }
        Ok(saved)
    }

    async fn maintenance_scope(
        &self,
        session: AgentSessionContext,
    ) -> AgentResult<AgentSessionContext> {
        if let Some(saved) = self.saved_session(&session).await? {
            return Ok(saved);
        }
        // Maintenance can also target a Session that has never admitted a Turn.
        let config = self.config.read().expect("Worker config lock");
        let definition = self.definition.read().expect("Worker definition lock");
        bind_session(session, &config, &definition)
    }

    async fn resolve_context(&self, context: &mut AgentContext) -> talos_error::TalosResult<()> {
        let personal_agent = self
            .definition
            .read()
            .expect("Worker definition lock")
            .conversation_session_id
            .is_some();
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
        let config = self.config.read().expect("Worker config lock poisoned");
        let catalog = talos_types::resolve_model_catalog(&config.llm);
        context.model = catalog
            .into_iter()
            .find(|model| {
                model.provider == context.model_selection.model_ref.provider
                    && model.model.id == context.model_selection.model_ref.id
            })
            .ok_or_else(|| {
                talos_error::TalosError::new(
                    talos_error::ErrorCode::ProviderUnavailable,
                    "The requested model is not configured on this Computer",
                )
            })?;
        context.model_selection.resolve_reasoning(&context.model)?;
        Ok(())
    }
}

impl AgentHarness for WorkerHarness {
    fn read_session_execution_state(
        &self,
        session: AgentSessionContext,
    ) -> AgentFuture<'_, AgentResult<Option<SessionExecutionState>>> {
        Box::pin(async move {
            let unadmitted_personal_child = self
                .definition
                .read()
                .expect("Worker definition lock")
                .conversation_session_id
                .as_deref()
                .is_some_and(|root| root != session.session_id);
            if unadmitted_personal_child && self.saved_session(&session).await?.is_none() {
                // This read-only port has no tree identity. Absence does not authorize admission.
                return Ok(None);
            }
            let session = self.resolve_session(session).await?;
            self.execution.read_session_execution_state(session).await
        })
    }

    fn fork_session_history(
        &self,
        params: agent_protocol::AgentSessionForkParams,
    ) -> AgentFuture<'_, AgentResult<i64>> {
        Box::pin(async move {
            let _admission = self.execution_gate.read().await;
            let source = self.resolve_session(params.source).await?;
            let mut target = self.resolve_session(params.target).await?;
            if target.agent_id != source.agent_id
                || target.workspace.user_id != source.workspace.user_id
                || target.workspace.workspace_id != source.workspace.workspace_id
            {
                return Err(talos_error::TalosError::authorization_denied());
            }
            target.definition = source.definition.clone();
            target.workspace = source.workspace.clone();
            self.history
                .fork_session_history(&source, &target, &params.at_turn_id)
                .await
        })
    }

    fn read_execution_payload(
        &self,
        mut params: AgentExecutionPayloadParams,
    ) -> AgentFuture<'_, AgentResult<AgentExecutionPayloadResult>> {
        Box::pin(async move {
            params.session = self.resolve_session(params.session).await?;
            self.execution.read_execution_payload(params).await
        })
    }
    fn read_session_events(
        &self,
        mut params: AgentSessionEventsParams,
    ) -> AgentFuture<'_, AgentResult<AgentSessionEventsResult>> {
        Box::pin(async move {
            params.session = self.resolve_session(params.session).await?;
            self.execution.read_session_events(params).await
        })
    }

    fn replay_admitted_run(
        &self,
        mut params: AgentRunParams,
    ) -> AgentFuture<'_, AgentResult<Option<AgentRunExecution>>> {
        Box::pin(async move {
            self.resolve_context(&mut params.context).await?;
            self.execution.replay_admitted_run(params).await
        })
    }

    fn start(&self, params: AgentRunParams) -> AgentFuture<'_, AgentResult<AgentRunExecution>> {
        Box::pin(async move {
            let guard = self.execution_permit().await?;
            let disabled_personal_agent = {
                let definition = self.definition.read().expect("Worker definition lock");
                definition.conversation_session_id.is_some() && !definition.enabled
            };
            if disabled_personal_agent {
                return Err(talos_error::TalosError::new(
                    talos_error::ErrorCode::Conflict,
                    "This Personal Agent is disabled.",
                ));
            }
            let checkout_guard = self.worktrees.execution_guard().await?;
            let mut params = params;
            self.resolve_context(&mut params.context).await?;
            self.worktrees.prepare_admission(&params.context).await?;
            let browser_guard = BrowserTurnGuard {
                browser: self.browser.clone(),
                session_id: params.context.session.session_id.clone(),
                turn_id: params.context.turn_id.clone(),
            };
            let execution = self.execution.start(params).await?;
            let execution = crate::worktree::guard_admission(execution, checkout_guard);
            Ok(guard_execution(execution, guard, Some(browser_guard)))
        })
    }
    fn submit_input(
        &self,
        params: AgentInputParams,
    ) -> AgentFuture<'_, AgentResult<AgentAdmission>> {
        self.execution.submit_input(params)
    }
    fn interrupt(
        &self,
        params: AgentInterruptParams,
    ) -> AgentFuture<'_, AgentResult<talos_agent_api::AgentInterruptOutcome>> {
        self.execution.interrupt(params)
    }
    fn compact_session(
        &self,
        context: AgentContext,
    ) -> AgentFuture<'_, AgentResult<AgentRunExecution>> {
        Box::pin(async move {
            let guard = self.execution_permit().await?;
            let mut context = context;
            self.resolve_context(&mut context).await?;
            let execution = self.execution.compact_session(context).await?;
            Ok(guard_execution(execution, guard, None))
        })
    }
    fn clear_session(
        &self,
        context: AgentSessionContext,
        expected_history_cursor: talos_types::SessionHistoryCursor,
    ) -> AgentFuture<'_, AgentResult<()>> {
        Box::pin(async move {
            let context = self.maintenance_scope(context).await?;
            self.execution
                .clear_session(context, expected_history_cursor)
                .await
        })
    }
    fn retire_session(
        &self,
        context: AgentSessionContext,
        expected_history_cursor: talos_types::SessionHistoryCursor,
    ) -> AgentFuture<'_, AgentResult<()>> {
        Box::pin(async move {
            let _checkout_guard = self.worktrees.execution_guard().await?;
            let context = self.maintenance_scope(context).await?;
            self.execution
                .retire_session(context, expected_history_cursor)
                .await
        })
    }
    fn close_session(
        &self,
        context: AgentSessionContext,
        expected_history_cursor: talos_types::SessionHistoryCursor,
    ) -> AgentFuture<'_, AgentResult<()>> {
        Box::pin(async move {
            let context = self.maintenance_scope(context).await?;
            self.execution
                .close_session(context, expected_history_cursor)
                .await
        })
    }
    fn stop_execution(&self, timeout: Duration) -> AgentFuture<'_, AgentResult<()>> {
        self.execution.stop_execution(timeout)
    }

    fn shutdown(&self, timeout: Duration) -> AgentFuture<'_, AgentResult<()>> {
        self.execution.shutdown(timeout)
    }

    fn generate_session_title(
        &self,
        params: AgentSessionTitleParams,
    ) -> AgentFuture<'_, AgentResult<Option<AgentSessionTitleResult>>> {
        Box::pin(self.generate_title(params))
    }

    fn form_dream_memory(
        &self,
        params: DreamMemoryParams,
    ) -> AgentFuture<'_, AgentResult<DreamMemoryResult>> {
        Box::pin(async move {
            let _guard = self.execution_gate.clone().read_owned().await;
            let mut params = params;
            params.session = self.resolve_session(params.session).await?;
            let replay = self.history.read_dream_formation(&params).await?;
            if replay.formation.is_some() {
                return Ok(replay);
            }
            let context = params.session;
            let observation = Arc::new(tokio::sync::Mutex::new(None));
            let observed = observation.clone();
            let history = self.history.clone();
            let session = context.clone();
            let result = self
                .kernel
                .resources_for(&context)?
                .form_dream_memory(
                    talos_agent_provider_kernel::KernelDreamMemoryParams {
                        session_id: context.session_id.clone(),
                        workspace_root: context.workspace.root.clone(),
                        memory_scope: scope(context.clone()),
                    },
                    |messages| async move {
                        let (response, usage) =
                            crate::builtin_model::chat(&self.config, &self.model_router, messages)
                                .await?;
                        let formation = DreamMemoryFormation {
                            covers_until_seq: None,
                            model_usage: usage,
                            failure: Some(
                                talos_error::TalosError::new(
                                    talos_error::ErrorCode::ServiceUnavailable,
                                    "Dream Memory formation was interrupted after its model call.",
                                )
                                .to_api_error(),
                            ),
                        };
                        let cursor = history.append_dream_formation(&session, &formation).await?;
                        *observed.lock().await = Some((cursor, formation));
                        Ok(response)
                    },
                )
                .await;
            let Some((cursor, mut formation)) = observation.lock().await.take() else {
                result?;
                return Ok(replay);
            };
            match result {
                Ok(result) => {
                    formation.covers_until_seq = result.covers_until_seq;
                    formation.failure = None;
                }
                Err(error) => {
                    talos_logging::report_error(&error);
                    formation.failure = Some(error.to_api_error());
                }
            }
            self.history
                .finish_dream_formation(&context, &cursor, &formation)
                .await?;
            Ok(DreamMemoryResult {
                formation: Some(formation),
                next_cursor: cursor,
                processed_until_seq: self.history.memory_progress(&context.session_id).await?,
            })
        })
    }

    fn read_workspace_memory(
        &self,
        context: AgentSessionContext,
    ) -> AgentFuture<'_, AgentResult<talos_memory::UserWorkspaceMemorySnapshot>> {
        Box::pin(async move {
            self.workspace_memory
                .read(&scope(self.resolve_session(context).await?))
                .await
        })
    }
    fn update_workspace_memory(
        &self,
        context: AgentSessionContext,
        update: UserWorkspaceMemoryUpdate,
    ) -> AgentFuture<'_, AgentResult<talos_memory::UserWorkspaceMemorySnapshot>> {
        Box::pin(async move {
            let scope = scope(self.resolve_session(context).await?);
            match update {
                UserWorkspaceMemoryUpdate::CreateEntry { entry } => {
                    self.workspace_memory.create_entry(&scope, entry).await
                }
                UserWorkspaceMemoryUpdate::UpdateEntry { key, update } => {
                    self.workspace_memory
                        .update_entry(&scope, &key, update)
                        .await
                }
                UserWorkspaceMemoryUpdate::UpsertEntry { entry } => {
                    self.workspace_memory.upsert_entry(&scope, entry).await
                }
                UserWorkspaceMemoryUpdate::ReplaceEntry { entry } => {
                    self.workspace_memory.replace_entry(&scope, entry).await
                }
                UserWorkspaceMemoryUpdate::RemoveEntry { key } => {
                    self.workspace_memory.remove_entry(&scope, &key).await
                }
                UserWorkspaceMemoryUpdate::ReplaceDocument {
                    content,
                    base_version,
                } => {
                    self.workspace_memory
                        .replace_document(&scope, content, base_version)
                        .await
                }
            }
        })
    }
}

fn bind_session(
    mut session: AgentSessionContext,
    config: &talos_config::Config,
    definition: &talos_agent::AgentDefinition,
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
    session.definition = Some(crate::definitions::info(definition));
    Ok(session)
}

fn scope(context: AgentSessionContext) -> MemoryScope {
    MemoryScope {
        workspace_id: context.workspace.workspace_id,
        user_id: context.workspace.user_id,
        workspace_root: context.workspace.root,
    }
}

/// Retain the node execution guard through the actual invocation settlement.
/// The existing paused admission, event channel and result remain unchanged.
fn guard_execution(
    mut execution: AgentRunExecution,
    guard: (
        tokio::sync::OwnedRwLockReadGuard<()>,
        tokio::sync::OwnedRwLockReadGuard<bool>,
    ),
    browser_guard: Option<BrowserTurnGuard>,
) -> AgentRunExecution {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let settlement = execution.settlement;
    tokio::spawn(async move {
        let result = settlement.recv().await;
        drop(browser_guard);
        drop(guard);
        let _ = sender.send(result);
    });
    execution.settlement = AgentRunSettlementReceiver::new(receiver);
    execution
}

#[path = "session_title.rs"]
mod session_title;

#[cfg(test)]
#[path = "harness_tests.rs"]
mod tests;

struct BrowserTurnGuard {
    browser: Arc<talos_browser::BrowserRuntime>,
    session_id: String,
    turn_id: String,
}
impl Drop for BrowserTurnGuard {
    fn drop(&mut self) {
        self.browser.finish_turn(&self.session_id, &self.turn_id);
    }
}
