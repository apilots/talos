use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use agent_protocol::AgentContext;
use talos_agent_api::AgentTurnRef;
use talos_error::{TalosError, TalosResult};
use talos_store::project::ProjectStore;
use talos_store::session::{
    PatchSessionParams, SessionQuery, SessionRecord, SessionRecordPatch, SessionStore,
    SessionTreeIdentity, SessionTreeScope,
};
use talos_types::{
    OptionalCurrentDirectoryPatch, SessionConfigOverridePolicy, SessionInfo, SessionPatch,
    TalosConfig, UserPermissionMode, DEFAULT_SESSION_TITLE,
};

use super::CreateSessionParams;

#[path = "environment.rs"]
mod environment;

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
    coordinator: Arc<dyn talos_coordinator::AgentCoordinator>,
    ownership: Arc<RwLock<execution_boundary::SessionExecutionOwnership>>,
    embedded_admin_auth: Option<Arc<dyn talos_auth::AuthService>>,
    managed_nodes: Option<crate::ProductNodeAccess>,
}

impl SessionService {
    pub(crate) async fn reject_nonterminal_turns(&self, node_id: &str) -> TalosResult<()> {
        if self
            .session_store
            .has_nonterminal_turns(Some(node_id))
            .await?
        {
            return Err(TalosError::new(
                talos_error::ErrorCode::Conflict,
                "Computer configuration cannot change while an Agent Turn is non-terminal",
            ));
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
        let project_directory = if let Some(project_id) = record.project_id.as_deref() {
            Some(
                self.project_store
                    .get_project(project_id)
                    .await?
                    .ok_or_else(|| {
                        TalosError::new(
                            talos_error::ErrorCode::ResourceNotFound,
                            format!("Project {} was not found.", project_id),
                        )
                    })?
                    .directory,
            )
        } else {
            None
        };
        if project_directory.is_some() {
            return Ok(project_directory);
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
            .filter(|project| project.user_id == user_id)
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
        child.tree_identity = SessionTreeIdentity::Primary;
        child.channel_id = None;
        child.thread_id = None;
        child.created_at = chrono::Utc::now()
            .timestamp_millis()
            .try_into()
            .map_err(|_| TalosError::internal("System time precedes Session creation."))?;
        child.last_activity = child.created_at;
        child.message_count = 0;
        child.latest_turn_seq = 0;
        child.memory_processed_until_event_seq = 0;
        child.usage = Default::default();
        child.pinned = false;
        self.session_store
            .insert_session_with_fork_boundary(&child, &scope.workspace.user_id, copied_through)
            .await?;
        Ok((child, copied_through))
    }

    pub(crate) async fn active_session_ids(
        &self,
        session_ids: &[String],
    ) -> TalosResult<std::collections::BTreeSet<String>> {
        self.session_store.active_session_ids(session_ids).await
    }

    pub(crate) async fn list_sessions(
        &self,
        query: SessionQuery,
        include_agent_identity: bool,
    ) -> TalosResult<Vec<SessionInfo>> {
        let records = self.session_store.list_session_records(&query).await?;
        let mut sessions = Vec::with_capacity(records.len());
        for record in &records {
            SessionConfigOverridePolicy::validate_conf(&record.conf)?;
            let mut info = self.session_info(record).await?;
            if include_agent_identity {
                info.agent_id = Some(record.agent_id.clone());
            }
            sessions.push(info);
        }
        Ok(sessions)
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
        self.ensure_child_sessions(prepared).await?;
        let record = prepared;
        let working_directory = match verified_checkout {
            Some(checkout) => Some(checkout),
            None => self.resolve_working_directory(record).await?,
        };
        let model_selection = Self::persisted_model_selection(record)?.clone();
        let session_context = self.build_agent_session_context(record).await?;
        Ok(AgentContext {
            tree_identity: record.tree_identity.clone(),
            history_cursor: self.session_store.get_history_cursor(&record.id).await?,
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

    pub(crate) async fn read_execution_payload(
        &self,
        params: agent_protocol::AgentExecutionPayloadParams,
    ) -> TalosResult<agent_protocol::AgentExecutionPayloadResult> {
        self.coordinator.read_execution_payload(params).await
    }

    pub(crate) async fn ensure_worker_execution_session(
        &self,
        session_id: &str,
    ) -> TalosResult<()> {
        self.session_store
            .ensure_worker_execution_session(session_id)
            .await
    }

    pub(crate) async fn load_record(&self, session_id: &str) -> TalosResult<Option<SessionRecord>> {
        self.session_store.get_session_record(session_id).await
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

    pub(crate) async fn has_active_subagent_turn(
        &self,
        tree_root_session_id: &str,
    ) -> TalosResult<bool> {
        self.session_store
            .has_active_subagent_turn(tree_root_session_id)
            .await
    }

    pub(crate) async fn patch_session(
        &self,
        record: SessionRecord,
        patch: SessionPatch,
    ) -> TalosResult<Option<SessionRecord>> {
        if patch.is_pin_only() {
            return self
                .session_store
                .patch_session(PatchSessionParams {
                    session_id: record.id,
                    change: SessionRecordPatch::Pinned(
                        patch.pinned.expect("pin-only patch includes pinned"),
                    ),
                    last_activity: record.last_activity,
                })
                .await;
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
        record.memory_processed_until_event_seq = 0;
        record.usage = talos_types::SessionUsage::default();
        Ok(record)
    }

    pub(crate) async fn set_generated_title(
        &self,
        identity: &talos_agent_api::AgentTurnRef,
        title: &str,
    ) -> TalosResult<()> {
        self.session_store
            .set_generated_title(identity, title)
            .await?;
        Ok(())
    }

    pub(crate) async fn discard_unstarted_session(&self, session_id: &str) -> TalosResult<bool> {
        self.session_store
            .discard_unstarted_session(session_id)
            .await
    }

    pub(crate) async fn delete_session(&self, record: SessionRecord) -> TalosResult<bool> {
        let session_id = &record.id;
        if matches!(record.tree_identity, SessionTreeIdentity::Subagent { .. }) {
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
        if !matches!(record.tree_identity, SessionTreeIdentity::Subagent { .. }) {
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
            tree_identity,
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
            memory_processed_until_event_seq: 0,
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
        let previous = record.clone();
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
            previous.conf != record.conf || previous.current_directory != record.current_directory;
        let binding = if changed {
            self.prepare_binding_update(&record, &previous).await?
        } else if patch.reset_permission_mode
            || patch.current_directory.is_some()
            || patch.conf.is_some()
        {
            // A retry can repair a lost RefreshBinding after the product commit.
            Some(
                self.build_prepared_agent_context(&record, AgentTurnRef::new(&record.id, ""), None)
                    .await?,
            )
        } else {
            None
        };
        let last_activity = chrono::Utc::now()
            .timestamp_millis()
            .try_into()
            .unwrap_or_default();
        let result = self
            .session_store
            .patch_session(PatchSessionParams {
                session_id: record.id,
                change: SessionRecordPatch::Settings {
                    conf: record.conf,
                    current_directory: record.current_directory,
                    pinned: patch.pinned,
                },
                last_activity,
            })
            .await;
        if let (Ok(Some(_)), Some(context)) = (&result, binding) {
            self.coordinator
                .session_harness(&context.session)
                .await?
                .message_queue(context, agent_protocol::QueueCommand::RefreshBinding)
                .await?;
        }
        result
    }

    async fn prepare_binding_update(
        &self,
        record: &SessionRecord,
        previous: &SessionRecord,
    ) -> TalosResult<Option<AgentContext>> {
        let context = match self
            .build_prepared_agent_context(record, AgentTurnRef::new(&record.id, ""), None)
            .await
        {
            Ok(context) => Some(context),
            // Preserve permission changes if the saved checkout disappeared. Without
            // a replacement binding, autonomous execution stays durably disabled.
            Err(error)
                if error.is_code(talos_error::ErrorCode::ResourceNotFound)
                    && record.conf.user_permission_mode != previous.conf.user_permission_mode
                    && record.conf.model_selection == previous.conf.model_selection
                    && record.current_directory == previous.current_directory
                    && self.worker_worktree_snapshot(record).await?.is_some() =>
            {
                None
            }
            Err(error) => return Err(error),
        };
        let scope = match &context {
            Some(context) => context.session.clone(),
            None => self.build_agent_session_context(record).await?,
        };
        // The Worker rejects busy Sessions and disables autonomous execution before
        // the product commit. A failed write cannot restore stale permissions.
        self.delivery_command(
            agent_protocol::DeliveryScope::Saved(Box::new(scope)),
            &record.user_id,
            agent_protocol::DeliveryCommand::InvalidatePolicy,
        )
        .await?;
        Ok(context)
    }

    pub(crate) async fn delivery_command(
        &self,
        scope: agent_protocol::DeliveryScope,
        owner: &str,
        command: agent_protocol::DeliveryCommand,
    ) -> TalosResult<agent_protocol::DeliveryReply> {
        self.coordinator
            .session_harness(scope.session())
            .await?
            .session_delivery(scope, owner.to_owned(), command)
            .await
    }
}

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "worker_binding_tests.rs"]
mod worker_binding_tests;
