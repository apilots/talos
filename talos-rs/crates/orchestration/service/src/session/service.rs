use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use agent_protocol::AgentContext;
use talos_agent_api::AgentTurnRef;
use talos_error::{TalosError, TalosResult};
use talos_store::project::ProjectStore;
use talos_store::session::{
    SessionQuery, SessionRecord, SessionStore, SessionTreeIdentity, SessionTreeScope,
};
use talos_types::{
    OptionalCurrentDirectoryPatch, SessionConfigOverridePolicy, SessionInfo, SessionPatch,
    TalosConfig, UserPermissionMode, DEFAULT_SESSION_TITLE,
};

use super::CreateSessionParams;

#[path = "environment.rs"]
mod environment;
#[path = "settings.rs"]
mod settings;

#[path = "worktree.rs"]
mod worktree;

#[path = "child_sessions.rs"]
mod child_sessions;
#[path = "execution_boundary.rs"]
mod execution_boundary;

#[derive(Clone)]
pub(crate) struct SessionService {
    session_store: Arc<dyn SessionStore>,
    project_store: Arc<dyn ProjectStore>,
    base_config: Arc<RwLock<TalosConfig>>,
    pub(crate) coordinator: Arc<dyn talos_coordinator::AgentCoordinator>,
    ownership: Arc<RwLock<execution_boundary::SessionExecutionOwnership>>,
    embedded_admin_auth: Option<Arc<dyn talos_auth::AuthService>>,
    managed_nodes: Option<crate::ProductNodeAccess>,
}

impl SessionService {
    pub(crate) async fn reject_nonterminal_turns(&self, node_id: &str) -> TalosResult<()> {
        self.reject_nonterminal_turns_for_owner(node_id, None).await
    }

    pub(crate) async fn reject_nonterminal_turns_for_owner(
        &self,
        node_id: &str,
        user_id: Option<&str>,
    ) -> TalosResult<()> {
        let records = self
            .session_store
            .list_session_records(&SessionQuery {
                execution_node_id: Some(node_id.to_owned()),
                user_id: user_id.map(str::to_owned),
                ..SessionQuery::default()
            })
            .await?;
        for record in records {
            let scope = self.build_agent_session_context(&record).await?;
            if self
                .coordinator
                .read_session_execution_state(scope)
                .await?
                .is_some_and(|state| state.active_turn.is_some())
            {
                return Err(TalosError::new(
                    talos_error::ErrorCode::Conflict,
                    "Computer configuration cannot change while an Agent Turn is non-terminal",
                ));
            }
        }
        Ok(())
    }

    pub fn new(
        session_store: Arc<dyn SessionStore>,
        project_store: Arc<dyn ProjectStore>,
        base_config: TalosConfig,
        coordinator: Arc<dyn talos_coordinator::AgentCoordinator>,
    ) -> Self {
        Self {
            session_store,
            project_store,
            base_config: Arc::new(RwLock::new(base_config)),
            coordinator,
            ownership: Default::default(),
            embedded_admin_auth: None,
            managed_nodes: None,
        }
    }

    pub(crate) fn with_managed_nodes(mut self, nodes: crate::ProductNodeAccess) -> Self {
        self.managed_nodes = Some(nodes);
        self
    }

    pub(crate) fn with_embedded_admin_auth(
        mut self,
        auth: Arc<dyn talos_auth::AuthService>,
    ) -> Self {
        self.embedded_admin_auth = Some(auth);
        self
    }

    fn persisted_model_selection(
        record: &SessionRecord,
    ) -> TalosResult<&talos_types::ModelSelection> {
        record.conf.model_selection.as_ref().ok_or_else(|| {
            TalosError::internal("Session uses an incompatible persisted session format: missing modelSelection.").context(format!(
                "session '{}' uses an incompatible persisted session format: missing modelSelection",
                record.id
            ))
        })
    }

    fn base_config_snapshot(&self) -> TalosConfig {
        self.base_config
            .read()
            .expect("session base config read lock")
            .clone()
    }

    pub(crate) fn kernel_timezone(&self) -> String {
        self.base_config_snapshot().agent.kernel.timezone
    }

    pub(crate) async fn session_info(&self, record: &SessionRecord) -> TalosResult<SessionInfo> {
        let model_selection = Self::persisted_model_selection(record)?.clone();
        Ok(SessionInfo {
            agent_id: talos_types::AgentProviderKind::is_session_agent_id(&record.agent_id)
                .then(|| record.agent_id.clone()),
            session_kind: record.session_kind,
            node_id: record.execution_node_id.clone(),
            id: record.id.clone(),
            title: record.title.clone(),
            user_id: record.user_id.clone(),
            source_type: record.source_type.clone(),
            source_provider: record.source_provider.clone(),
            model_selection,
            configured_default_mode: None,
            effective_mode: record.conf.user_permission_mode,
            created_at: record.created_at,
            last_activity: record.last_activity,
            message_count: record.message_count,
            usage: record.usage.clone(),
            project_id: record.project_id.clone(),
            current_directory: record.current_directory.clone(),
            pinned: record.pinned,
        })
    }

    /// Resolve the saved directory shared by execution and Session file preview.
    pub(crate) async fn resolve_working_directory(
        &self,
        record: &SessionRecord,
    ) -> TalosResult<Option<PathBuf>> {
        if let Some(binding) = self.worker_worktree_binding(record).await? {
            return Ok(Some(binding.checkout_root));
        }
        self.resolve_unbound_directory(record).await
    }

    pub(crate) async fn resolve_unbound_directory(
        &self,
        record: &SessionRecord,
    ) -> TalosResult<Option<PathBuf>> {
        if let Some(id) = record.project_id.as_deref() {
            let p = self
                .project_store
                .get_project(id)
                .await?
                .filter(|p| {
                    p.user_id == record.user_id
                        && p.execution_node_id == record.execution_node_id
                        && !p.retiring
                        && !p.pending
                })
                .ok_or_else(|| {
                    TalosError::new(
                        talos_error::ErrorCode::ResourceNotFound,
                        "Project not found.",
                    )
                })?;
            let worker = self
                .coordinator
                .worker_environment(&record.execution_node_id, &record.user_id)
                .await?;
            return Ok(Some(
                crate::project::ProjectService::resolve(
                    self.project_store.as_ref(),
                    worker.as_ref(),
                    Self::environment_context(&record.user_id, None),
                    p,
                    None,
                )
                .await?
                .directory,
            ));
        }
        if record.current_directory.is_some() {
            return Ok(record.current_directory.clone());
        }
        // The execution node resolves the implicit Workspace from its own configuration.
        Ok(None)
    }

    async fn validate_project_binding(
        &self,
        project_id: &str,
        user_id: &str,
        node_id: &str,
    ) -> TalosResult<()> {
        let project = self
            .project_store
            .get_project(project_id)
            .await?
            .filter(|project| project.user_id == user_id && !project.retiring && !project.pending)
            .ok_or_else(|| {
                TalosError::new(
                    talos_error::ErrorCode::ResourceNotFound,
                    format!("Project {project_id} was not found."),
                )
            })?;
        if project.execution_node_id != node_id {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Session and Project Worker bindings differ",
            ));
        }
        if project.project_id.trim().is_empty() {
            return Err(TalosError::internal(
                "project store returned an empty project_id",
            ));
        }
        Ok(())
    }

    pub(crate) async fn create_session(
        &self,
        params: CreateSessionParams,
    ) -> TalosResult<SessionRecord> {
        self.create_session_with_tree_identity(params, SessionTreeIdentity::Primary)
            .await
    }

    #[cfg(test)]
    pub(crate) async fn create_subagent_session(
        &self,
        params: CreateSessionParams,
        parent: AgentTurnRef,
        tree_root_session_id: String,
        agent_path: talos_types::AgentPath,
    ) -> TalosResult<SessionRecord> {
        self.create_session_with_tree_identity(
            params,
            SessionTreeIdentity::Subagent {
                parent,
                tree_root_session_id,
                path: agent_path,
            },
        )
        .await
    }

    async fn create_session_with_tree_identity(
        &self,
        mut params: CreateSessionParams,
        tree_identity: SessionTreeIdentity,
    ) -> TalosResult<SessionRecord> {
        if let Some(project_id) = params.project_id.as_deref() {
            self.validate_project_binding(project_id, &params.user_id, &params.execution_node_id)
                .await?;
        }
        params.current_directory = self
            .normalize_current_directory(
                &params.execution_node_id,
                &params.user_id,
                params.current_directory,
            )
            .await?;
        let record = self.build_session_record(params, tree_identity).await?;
        self.save_initial_settings(&record, &record.user_id).await?;
        self.session_store.insert_session_record(&record).await?;
        Ok(record)
    }

    pub(crate) async fn publish_fork_worker_copy(
        &self,
        binding: &SessionRecord,
        source_id: &str,
        child_exists: bool,
        child_id: &str,
        turn: String,
    ) -> TalosResult<(SessionRecord, i64)> {
        let scope = self.build_agent_session_context(binding).await?;
        let target = agent_protocol::AgentSessionContext {
            definition: None,
            session_id: child_id.into(),
            ..scope.clone()
        };
        let worker = self.coordinator.session_harness(&scope).await?;
        let copied_through = worker
            .fork_session_history(agent_protocol::AgentSessionForkParams {
                source: agent_protocol::AgentSessionContext {
                    definition: None,
                    session_id: source_id.into(),
                    ..scope.clone()
                },
                target,
                at_turn_id: turn,
            })
            .await?;
        if child_exists {
            return Ok((binding.clone(), copied_through));
        }
        if copied_through <= 0 {
            return Err(TalosError::new(
                talos_error::ErrorCode::Conflict,
                "The Worker did not publish a completed Fork prefix.",
            ));
        }
        let mut child = binding.clone();
        child.id = child_id.into();
        child.tree_root_session_id = None;
        child.channel_id = None;
        child.thread_id = None;
        child.created_at = chrono::Utc::now()
            .timestamp_millis()
            .try_into()
            .map_err(|_| TalosError::internal("System time precedes Session creation."))?;
        child.last_activity = child.created_at;
        child.message_count = 0;
        child.latest_turn_seq = 0;
        child.usage = Default::default();
        child.pinned = false;
        self.save_initial_settings(&child, &scope.workspace.user_id)
            .await?;
        self.session_store
            .insert_session_with_fork_boundary(&child, &scope.workspace.user_id, copied_through)
            .await?;
        Ok((child, copied_through))
    }

    pub(crate) async fn list_sessions(
        &self,
        query: SessionQuery,
        include_agent_identity: bool,
    ) -> TalosResult<Vec<talos_types::SessionListEntry>> {
        let mut query = query;
        let limit = query.limit.take().unwrap_or(usize::MAX);
        let offset = query.offset.take().unwrap_or_default();
        let records = self.session_store.list_session_records(&query).await?;
        let mut sessions = Vec::with_capacity(records.len());
        for record in records {
            let display = self.read_or_change_settings(&record, None, None).await?;
            let has_active_turn = display.has_active_turn;
            let record = Self::apply_display(record, display)?;
            SessionConfigOverridePolicy::validate_conf(&record.conf)?;
            let mut info = self.session_info(&record).await?;
            if include_agent_identity {
                info.agent_id = Some(record.agent_id.clone());
            }
            sessions.push(talos_types::SessionListEntry {
                session: info,
                has_active_turn,
            });
        }
        sessions.sort_unstable_by(|a, b| {
            b.session
                .last_activity
                .cmp(&a.session.last_activity)
                .then_with(|| a.session.id.cmp(&b.session.id))
        });
        Ok(sessions.into_iter().skip(offset).take(limit).collect())
    }

    /// Prepare a product-authorized request. The Worker owns effective model and path resolution.
    pub(crate) async fn build_agent_context(
        &self,
        record: &SessionRecord,
        identity: AgentTurnRef,
    ) -> TalosResult<AgentContext> {
        let prepared = self.prepare_execution(record).await?;
        self.build_prepared_agent_context(&prepared, identity, /* verified_checkout */ None)
            .await
    }

    pub(crate) async fn build_prepared_agent_context(
        &self,
        prepared: &SessionRecord,
        identity: AgentTurnRef,
        verified_checkout: Option<PathBuf>,
    ) -> TalosResult<AgentContext> {
        if prepared.id != identity.session_id {
            return Err(TalosError::internal(
                "Agent identity does not match its source Session",
            ));
        }
        if prepared.agent_id.trim().is_empty() {
            return Err(
                TalosError::internal("Session is missing its Agent binding.").context(format!(
                    "session '{}' is missing its Agent binding",
                    prepared.id
                )),
            );
        }

        let record = prepared;
        let working_directory = match verified_checkout {
            Some(checkout) => Some(checkout),
            // Admission needs the persisted location, not permission to use it.
            // Keep stale paths pinned; checkout-dependent operations verify them separately.
            None => match self.worker_worktree_snapshot(record).await? {
                Some(binding) => Some(binding.checkout_root),
                None => self.resolve_unbound_directory(record).await?,
            },
        };
        let model_selection = Self::persisted_model_selection(record)?.clone();
        let session_context = self.build_agent_session_context(record).await?;
        let generation = self.product_history_generation(&record.id).await?;
        let history_cursor = self
            .coordinator
            .read_session_execution_state(session_context.clone())
            .await?
            .map(|state| state.history_cursor)
            .unwrap_or(talos_types::SessionHistoryCursor {
                history_generation: generation,
                ..Default::default()
            });
        Ok(AgentContext {
            tree_identity: self.worker_tree_identity(record).await?,
            history_cursor: Some(history_cursor),
            session: session_context,
            turn_id: identity.turn_id,
            project_id: record.project_id.clone(),
            working_directory,
            environment: record.environment.clone(),
            model: None,
            model_selection,
            permission_mode: record.conf.user_permission_mode,
        })
    }

    pub(crate) async fn load_record(&self, session_id: &str) -> TalosResult<Option<SessionRecord>> {
        match self.load_binding(session_id).await? {
            Some(record) => self.resolve_settings(record).await.map(Some),
            other => Ok(other),
        }
    }

    pub(crate) async fn list_subagent_tree_records(
        &self,
        tree_root_session_id: String,
        limit: Option<usize>,
    ) -> TalosResult<Vec<SessionRecord>> {
        self.session_store
            .list_session_records(&SessionQuery {
                tree_scope: SessionTreeScope::SubagentTree {
                    tree_root_session_id,
                },
                limit,
                ..SessionQuery::default()
            })
            .await
    }

    pub(crate) async fn patch_session(
        &self,
        record: SessionRecord,
        patch: SessionPatch,
    ) -> TalosResult<Option<SessionRecord>> {
        if patch.is_pin_only() {
            let mut record = record;
            record.pinned = self
                .read_or_change_settings(&record, patch.pinned, None)
                .await?
                .pinned;
            return Ok(Some(record));
        }
        Self::persisted_model_selection(&record)?;
        SessionConfigOverridePolicy::validate_conf(&record.conf)?;
        let patch = self.normalize_session_patch(&record, patch).await?;
        self.apply_session_patch(record, patch).await
    }

    pub(crate) async fn clear_session_history(
        &self,
        mut record: SessionRecord,
    ) -> TalosResult<SessionRecord> {
        let cleared_at = chrono::Utc::now()
            .timestamp_millis()
            .try_into()
            .unwrap_or_default();
        if !self
            .session_store
            .clear_session_history(&record.id, cleared_at)
            .await?
        {
            return Err(TalosError::new(
                talos_error::ErrorCode::ResourceNotFound,
                format!("Session {} was not found.", record.id),
            ));
        }
        record.title = DEFAULT_SESSION_TITLE.to_string();
        record.last_activity = cleared_at;
        record.message_count = 0;
        record.latest_turn_seq = 0;
        record.usage = talos_types::SessionUsage::default();
        Ok(record)
    }

    pub(crate) async fn discard_unstarted_session(&self, session_id: &str) -> TalosResult<bool> {
        self.session_store
            .discard_unstarted_session(session_id)
            .await
    }

    pub(crate) async fn delete_session(&self, record: SessionRecord) -> TalosResult<bool> {
        let session_id = &record.id;
        if record.tree_root_session_id.is_some() {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                format!("session '{session_id}' is controlled by its parent agent"),
            ));
        }
        self.session_store.delete_session_tree(session_id).await
    }

    #[cfg(test)]
    pub(crate) async fn delete_subagent_session(&self, record: SessionRecord) -> TalosResult<bool> {
        let session_id = &record.id;
        if record.tree_root_session_id.is_none() {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                format!("session '{session_id}' is not a subagent session"),
            ));
        }
        self.session_store.delete_session_record(session_id).await
    }

    async fn normalize_session_patch(
        &self,
        record: &SessionRecord,
        mut patch: SessionPatch,
    ) -> TalosResult<SessionPatch> {
        if let Some(OptionalCurrentDirectoryPatch::Set { path }) = patch.current_directory.as_ref()
        {
            if self
                .session_store
                .is_personal_agent_conversation(record)
                .await?
            {
                return Err(TalosError::new(
                    talos_error::ErrorCode::InvalidRequest,
                    "Personal Agent conversations do not bind a project directory.",
                ));
            }
            patch.current_directory = self
                .normalize_current_directory(
                    &record.execution_node_id,
                    &record.user_id,
                    Some(path.clone()),
                )
                .await?
                .map(|path| OptionalCurrentDirectoryPatch::Set { path });
        }
        Ok(patch)
    }

    fn validate_permission_override(
        catalog: &talos_types::ModelListResponse,
        mode: Option<UserPermissionMode>,
    ) -> TalosResult<()> {
        if catalog.default_model_selection.agent_options.is_some()
            && mode.is_some_and(|mode| !catalog.permission_modes.contains(&mode))
        {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Unsupported Agent permission mode",
            ));
        }
        Ok(())
    }

    async fn build_session_record(
        &self,
        params: CreateSessionParams,
        tree_identity: SessionTreeIdentity,
    ) -> TalosResult<SessionRecord> {
        let session_kind = self
            .authorize_worker(&params.execution_node_id, &params.user_id)
            .await?;
        let worker = self
            .coordinator
            .worker_environment(&params.execution_node_id, &params.user_id)
            .await?;
        worker
            .workspace_info(Self::environment_context(
                &params.user_id,
                Some(params.workspace_id.clone()),
            ))
            .await?;
        let session_id = params
            .session_id
            .unwrap_or_else(|| uuid::Uuid::now_v7().to_string());
        let catalog = worker
            .list_models(
                Self::environment_context(&params.user_id, Some(params.workspace_id.clone())),
                agent_protocol::ModelListParams {
                    agent_id: Some(params.target_agent.clone()),
                    provider_kind: None,
                    refresh: false,
                },
            )
            .await?;
        let effective_selection = params
            .model_selection
            .unwrap_or_else(|| catalog.default_model_selection.clone());
        let base_conf =
            SessionConfigOverridePolicy::single_model_selection_conf(&effective_selection);
        let mut conf = params
            .conf
            .as_ref()
            .map(|patch_conf| SessionConfigOverridePolicy::merge_conf(&base_conf, patch_conf))
            .unwrap_or(base_conf);
        SessionConfigOverridePolicy::validate_conf(&conf)?;
        Self::validate_permission_override(&catalog, conf.user_permission_mode)?;
        let selection = conf.model_selection.get_or_insert(effective_selection);
        talos_types::ModelListResponse::resolve_catalog_selection(
            &params.target_agent,
            catalog,
            selection,
        )?;
        let now = chrono::Utc::now().timestamp_millis();
        let source = params.source;
        let record = SessionRecord {
            session_kind,
            id: session_id,
            agent_id: params.target_agent,
            execution_node_id: params.execution_node_id,
            tree_root_session_id: match tree_identity {
                SessionTreeIdentity::Primary => None,
                SessionTreeIdentity::Subagent {
                    tree_root_session_id,
                    ..
                } => Some(tree_root_session_id),
            },
            workspace_id: params.workspace_id,
            title: DEFAULT_SESSION_TITLE.to_string(),
            user_id: params.user_id,
            source_type: source.source_type,
            source_provider: source.source_provider,
            channel_id: source.channel_id,
            thread_id: source.thread_id,
            environment: source.environment,
            created_at: now.try_into().unwrap_or_default(),
            last_activity: now.try_into().unwrap_or_default(),
            message_count: 0,
            latest_turn_seq: 0,
            usage: Default::default(),
            conf,
            project_id: params.project_id,
            current_directory: params.current_directory,
            pinned: false,
        };
        Ok(record)
    }

    async fn apply_session_patch(
        &self,
        mut record: SessionRecord,
        patch: SessionPatch,
    ) -> TalosResult<Option<SessionRecord>> {
        let expected = settings::settings(&record)?;
        let previous_conf = record.conf.clone();
        let previous_directory = record.current_directory.clone();
        if patch.reset_permission_mode {
            if patch
                .conf
                .as_ref()
                .is_some_and(|conf| conf.user_permission_mode.is_some())
            {
                return Err(TalosError::new(
                    talos_error::ErrorCode::InvalidRequest,
                    "Cannot set and reset Session permissions together.",
                ));
            }
            record.conf.user_permission_mode = None;
        }
        if let Some(conf) = patch.conf.as_ref() {
            SessionConfigOverridePolicy::validate_conf(conf)?;
            let native_override = conf.user_permission_mode.is_some()
                && Self::persisted_model_selection(&record)?
                    .agent_options
                    .is_some();
            if conf.model_selection.is_some() || native_override {
                let catalog = self
                    .worker_environment(&record.execution_node_id, &record.user_id)
                    .await?
                    .list_models(
                        Self::environment_context(
                            &record.user_id,
                            Some(record.workspace_id.clone()),
                        ),
                        agent_protocol::ModelListParams {
                            agent_id: Some(record.agent_id.clone()),
                            provider_kind: None,
                            refresh: false,
                        },
                    )
                    .await?;
                Self::validate_permission_override(&catalog, conf.user_permission_mode)?;
                if let Some(selection) = &conf.model_selection {
                    talos_types::ModelListResponse::resolve_catalog_selection(
                        &record.agent_id,
                        catalog,
                        selection,
                    )?;
                }
            }
            record.conf = SessionConfigOverridePolicy::merge_conf(&record.conf, conf);
        }
        if let Some(current_directory_patch) = &patch.current_directory {
            match current_directory_patch {
                OptionalCurrentDirectoryPatch::Set { path } => {
                    record.current_directory = Some(path.clone());
                }
                OptionalCurrentDirectoryPatch::Clear => {
                    record.current_directory = None;
                }
            }
        }
        let changed =
            previous_conf != record.conf || previous_directory != record.current_directory;
        if changed {
            self.ensure_execution_product_binding(&record).await?;
            record.pinned = self
                .patch_worker_binding(&record, expected, patch.pinned)
                .await?;
        } else {
            self.ensure_worker_idle(&record).await?;
            record.pinned = self
                .read_or_change_settings(&record, patch.pinned, Some(expected))
                .await?
                .pinned;
        }
        Ok(Some(record))
    }

    pub(crate) async fn send_to_worker(
        &self,
        record: &SessionRecord,
        request: talos_types::SessionSendRequest,
    ) -> TalosResult<talos_types::SessionSendResponse> {
        let context = self
            .build_prepared_agent_context(record, AgentTurnRef::new(&record.id, ""), None)
            .await?;
        self.coordinator
            .session_harness(&context.session)
            .await?
            .session_send(context, record.user_id.clone(), request)
            .await
    }

    async fn patch_worker_binding(
        &self,
        record: &SessionRecord,
        expected: agent_protocol::SessionSettings,
        pinned: Option<bool>,
    ) -> TalosResult<bool> {
        // Worker checks the actual idle boundary before changing the policy
        // retained by queued messages and autonomous Turns.
        let context = self
            .build_prepared_agent_context(record, AgentTurnRef::new(&record.id, ""), None)
            .await?;
        let command = agent_protocol::QueueCommand::PatchBinding {
            expected: Box::new(expected),
            settings: Box::new(settings::settings(record)?),
            generation: self.product_history_generation(&record.id).await?,
            pinned,
        };
        self.coordinator
            .session_harness(&context.session)
            .await?
            .message_queue(context, command)
            .await?
            .pinned
            .ok_or_else(|| TalosError::internal("Missing Session patch confirmation."))
    }
}

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "worker_binding_tests.rs"]
mod worker_binding_tests;
