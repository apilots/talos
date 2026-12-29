use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use agent_protocol::AgentContext;
use talos_agent_api::AgentTurnRef;
use talos_error::{TalosError, TalosResult};
use talos_store::project::ProjectStore;
use talos_store::session::{
    SessionBinding, SessionQuery, SessionRecord, SessionStore, SessionTreeIdentity,
    SessionTreeScope,
};
use talos_types::{
    OptionalCurrentDirectoryPatch, SessionConfigOverridePolicy, SessionInfo, SessionPatch,
    UserPermissionMode, DEFAULT_SESSION_TITLE,
};

use super::CreateSessionParams;
use super::{execution_boundary, settings};

/// Validated settings for a pending mutation. The Store compares the captured
/// settings again at commit, including after a journaled Git operation.
pub(crate) struct PreparedSessionPatch {
    pub(crate) record: SessionRecord,
    expected: agent_protocol::SessionSettings,
    next: agent_protocol::SessionSettings,
    pinned: Option<bool>,
    title: Option<String>,
}

#[derive(Clone)]
pub(crate) struct SessionService {
    agent_metadata: Arc<RwLock<Option<Arc<dyn talos_store::agent::AgentStore>>>>,
    pub(super) session_store: Arc<dyn SessionStore>,
    pub(super) project_store: Arc<dyn ProjectStore>,
    pub(super) nodes: Option<crate::NodeAccess>,
    pub(super) environment: Option<Arc<dyn agent_protocol::NodeEnvironment>>,
    pub(crate) worktrees: Option<Arc<crate::workspace::WorktreeService>>,
    pub(crate) execution_store: Option<Arc<talos_store::SqliteExecutionStore>>,
    pub(super) management_targets:
        Option<Arc<std::collections::HashSet<talos_agent::ProviderInstanceKey>>>,
    pub(super) session_gate: crate::turns::SessionGate,
    pub(super) stopped: tokio_util::sync::CancellationToken,
    pub(crate) ownership: Arc<RwLock<execution_boundary::SessionExecutionOwnership>>,
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) test_faults: Option<Arc<crate::test_support::runtime::TestExecutionFaults>>,
}

impl SessionService {
    pub(crate) async fn session_titles(
        &self,
        ids: &[String],
    ) -> TalosResult<std::collections::HashMap<String, Option<String>>> {
        let mut titles = std::collections::HashMap::with_capacity(ids.len());
        for id in ids {
            if let Some(record) = self.session_store.load_hydrated_session(id).await? {
                let title = (!record.title.trim().is_empty()).then_some(record.title);
                titles.insert(id.clone(), title);
            }
        }
        Ok(titles)
    }

    pub(crate) async fn session_unbound_directories(
        &self,
        ids: &[String],
    ) -> TalosResult<std::collections::HashMap<String, std::path::PathBuf>> {
        let mut dirs = std::collections::HashMap::with_capacity(ids.len());
        for id in ids {
            let Some(record) = self.session_store.load_hydrated_session(id).await? else {
                continue;
            };
            if let Ok(Some(dir)) = self.resolve_unbound_directory(&record).await {
                dirs.insert(id.clone(), dir);
            }
        }
        Ok(dirs)
    }

    pub(crate) fn set_agent_metadata(&self, store: Arc<dyn talos_store::agent::AgentStore>) {
        *self
            .agent_metadata
            .write()
            .expect("session agent metadata lock") = Some(store);
    }

    pub(crate) fn agent_store(&self) -> Option<Arc<dyn talos_store::agent::AgentStore>> {
        self.agent_metadata
            .read()
            .expect("session agent metadata lock")
            .clone()
    }

    pub(crate) async fn local_session_count(&self, owner: &str) -> TalosResult<usize> {
        self.session_store
            .count_session_records(&SessionQuery {
                user_id: Some(owner.into()),
                tree_scope: SessionTreeScope::Primary,
                exclude_read_only: true,
                ..SessionQuery::default()
            })
            .await
    }

    pub fn new(
        session_store: Arc<dyn SessionStore>,
        project_store: Arc<dyn ProjectStore>,
        nodes: Option<crate::NodeAccess>,
        capabilities: &crate::turns::ExecutionCapabilities,
    ) -> Self {
        Self {
            agent_metadata: Default::default(),
            session_store,
            project_store,
            nodes,
            environment: capabilities.environment().cloned(),
            worktrees: capabilities.worktrees().cloned(),
            execution_store: capabilities.execution_store().cloned(),
            management_targets: capabilities.management_targets().cloned(),
            session_gate: capabilities.session_gate(),
            stopped: capabilities.stop_token(),
            ownership: Arc::new(RwLock::new(execution_boundary::SessionExecutionOwnership {
                owner: capabilities.session_owner().cloned(),
                peer_id: capabilities.peer_id().map(str::to_owned),
            })),
            #[cfg(any(test, feature = "test-support"))]
            test_faults: capabilities
                .test_fixture()
                .and_then(|fixture| fixture.test_faults.clone()),
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn set_session_owner(&self, owner: talos_run_control::SessionOwner) {
        self.ownership
            .write()
            .expect("Session ownership lock")
            .owner = Some(owner);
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

    pub(crate) async fn find_agent_conversation(
        &self,
        session_id: &str,
    ) -> TalosResult<Option<(String, bool)>> {
        self.session_store.find_agent_conversation(session_id).await
    }

    pub(crate) async fn session_info(&self, record: &SessionRecord) -> TalosResult<SessionInfo> {
        let model_selection = Self::persisted_model_selection(record)?.clone();
        Ok(SessionInfo {
            provider_kind: record.provider_kind,
            bound_agent_id: record.bound_agent_id.clone(),
            session_kind: record.session_kind,
            node_id: talos_types::LOCAL_COMPUTER_ID.to_owned(),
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
        self.effective_directory(record, self.execution_worktree_binding(record).await?)
            .await
    }

    // Preview verifies the checkout first. Turn admission keeps an unavailable
    // checkout pinned so that Kernel can still chat without writing elsewhere.
    async fn effective_directory(
        &self,
        record: &SessionRecord,
        checkout: Option<talos_types::SessionWorktreeBinding>,
    ) -> TalosResult<Option<PathBuf>> {
        if let Some(binding) = checkout {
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
                .filter(|p| p.user_id == record.user_id && !p.directory.as_os_str().is_empty())
                .ok_or_else(|| {
                    TalosError::new(
                        talos_error::ErrorCode::ResourceNotFound,
                        "Project not found.",
                    )
                })?;
            return Ok(Some(p.directory));
        }
        if record.current_directory.is_some() {
            return Ok(record.current_directory.clone());
        }
        // The execution node resolves the implicit Workspace from its own configuration.
        Ok(None)
    }

    async fn validate_project_binding(&self, project_id: &str, user_id: &str) -> TalosResult<()> {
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
        let kind = if params.bound_agent_id.is_some() {
            talos_types::SessionKind::Primary
        } else {
            talos_types::SessionKind::Standard
        };
        self.create_session_with_tree_identity(params, SessionTreeIdentity::Primary, kind)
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
            talos_types::SessionKind::Standard,
        )
        .await
    }

    pub(super) async fn create_session_with_tree_identity(
        &self,
        mut params: CreateSessionParams,
        tree_identity: SessionTreeIdentity,
        kind: talos_types::SessionKind,
    ) -> TalosResult<SessionRecord> {
        if let Some(project_id) = params.project_id.as_deref() {
            self.validate_project_binding(project_id, &params.user_id)
                .await?;
        }
        params.current_directory = self
            .normalize_current_directory(
                talos_types::LOCAL_COMPUTER_ID,
                &params.user_id,
                params.current_directory,
            )
            .await?;
        let record = self
            .build_session_record(params, tree_identity, kind)
            .await?;
        self.session_store.insert_session_record(&record).await?;
        Ok(record)
    }

    pub(crate) async fn insert_forked_session(
        &self,
        binding: &SessionRecord,
        scope: &agent_protocol::AgentSessionContext,
        child_exists: bool,
        child_id: &str,
        copied_through: i64,
    ) -> TalosResult<(SessionRecord, i64)> {
        if child_exists {
            return Ok((binding.clone(), copied_through));
        }
        if copied_through <= 0 {
            return Err(TalosError::new(
                talos_error::ErrorCode::Conflict,
                "The execution runtime did not publish a completed Fork prefix.",
            ));
        }
        let mut child = binding.clone();
        child.id = child_id.into();
        child.tree_root_session_id = None;
        child.created_at = chrono::Utc::now()
            .timestamp_millis()
            .try_into()
            .map_err(|_| TalosError::internal("System time precedes Session creation."))?;
        child.last_activity = child.created_at;
        child.message_count = 0;
        child.latest_turn_seq = 0;
        child.usage = Default::default();
        child.pinned = false;
        self.session_store
            .insert_session_in_workspace(&child, &scope.workspace.user_id)
            .await?;
        Ok((child, copied_through))
    }

    /// Prepare a product-authorized request. Execution owns effective model and path resolution.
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
        if prepared
            .bound_agent_id
            .as_deref()
            .is_some_and(|agent_id| agent_id.trim().is_empty())
        {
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
            None => {
                self.effective_directory(record, self.execution_worktree_snapshot(record).await?)
                    .await?
            }
        };
        let model_selection = Self::persisted_model_selection(record)?.clone();
        let session_context = self.build_agent_session_context(&record.binding()).await?;
        let history_cursor = self
            .read_session_execution_state(session_context.clone())
            .await?
            .map(|state| state.history_cursor)
            .unwrap_or_default();
        Ok(AgentContext {
            tree_identity: self.execution_tree_identity(record).await?,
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
        self.session_store.load_hydrated_session(session_id).await
    }

    pub(crate) async fn list_subagent_tree_bindings(
        &self,
        tree_root_session_id: String,
        limit: Option<usize>,
    ) -> TalosResult<Vec<SessionBinding>> {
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

    pub(crate) async fn patch_existing_session(
        &self,
        session: SessionRecord,
        patch: SessionPatch,
    ) -> TalosResult<crate::sessions::PatchedSession> {
        self.ensure_execution_supported(&session.id).await?;
        let session_id = session.id.clone();
        self.patch_session(session, patch).await?.ok_or_else(|| {
            TalosError::new(
                talos_error::ErrorCode::ResourceNotFound,
                format!("Session {session_id} was not found."),
            )
        })
    }

    pub(crate) async fn patch_session(
        &self,
        mut record: SessionRecord,
        mut patch: SessionPatch,
    ) -> TalosResult<Option<super::PatchedSession>> {
        if let Some(title) = &mut patch.title {
            *title = title.trim().to_owned();
            if title.is_empty() || title == DEFAULT_SESSION_TITLE {
                return Err(TalosError::new(
                    talos_error::ErrorCode::InvalidRequest,
                    "A Session title must be non-empty and different from the default title.",
                ));
            }
            record.title.clone_from(title);
        }
        if patch.is_metadata_only() {
            if !self
                .session_store
                .set_session_metadata(&record.id, patch.pinned, patch.title.as_deref())
                .await?
            {
                return Ok(None);
            }
            record.pinned = patch.pinned.unwrap_or(record.pinned);
            return Ok(Some(super::PatchedSession {
                record,
                settings_changed: false,
            }));
        }
        self.reject_pending_switch(&record.id).await?;
        let prepared = self.prepare_session_patch(record, patch).await?;
        self.commit_session_patch(prepared).await
    }

    pub(crate) async fn discard_unstarted_session(&self, session_id: &str) -> TalosResult<bool> {
        self.session_store
            .discard_unstarted_session(session_id)
            .await
    }

    pub(crate) async fn delete_session(&self, record: SessionBinding) -> TalosResult<bool> {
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
            if self.session_store.is_agent_conversation(record).await? {
                return Err(TalosError::new(
                    talos_error::ErrorCode::InvalidRequest,
                    "Agent conversations do not bind a project directory.",
                ));
            }
            patch.current_directory = self
                .normalize_current_directory(
                    talos_types::LOCAL_COMPUTER_ID,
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

    pub(crate) async fn build_session_record(
        &self,
        params: CreateSessionParams,
        tree_identity: SessionTreeIdentity,
        session_kind: talos_types::SessionKind,
    ) -> TalosResult<SessionRecord> {
        let environment = self
            .local_environment(talos_types::LOCAL_COMPUTER_ID, &params.user_id)
            .await?;
        environment
            .workspace_info(Self::environment_context(
                &params.user_id,
                Some(params.workspace_id.clone()),
            ))
            .await?;
        let session_id = params
            .session_id
            .unwrap_or_else(|| uuid::Uuid::now_v7().to_string());
        let model_params = match params.bound_agent_id.as_deref() {
            Some(agent_id) => agent_protocol::ModelListParams {
                provider_kind: None,
                agent_id: Some(agent_id.to_owned()),
                refresh: false,
            },
            None => agent_protocol::ModelListParams {
                provider_kind: Some(params.provider_kind),
                agent_id: None,
                refresh: false,
            },
        };
        let catalog = environment
            .list_models(
                Self::environment_context(&params.user_id, Some(params.workspace_id.clone())),
                model_params,
            )
            .await?;
        let selection = match (params.model_selection, params.bound_agent_id.as_deref()) {
            (None, Some(agent_id)) if session_kind != talos_types::SessionKind::Standard => {
                match self.agent_store() {
                    Some(store) => store
                        .read_agent_presentation(agent_id, &params.user_id)
                        .await?
                        .and_then(|presentation| presentation.model_selection)
                        .map(|selection| Self::inherited_selection(&catalog, selection)),
                    None => None,
                }
            }
            (selection, _) => selection,
        };
        let effective_selection =
            selection.unwrap_or_else(|| catalog.default_model_selection.clone());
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
            params.provider_kind,
            catalog,
            selection,
        )?;
        let now = chrono::Utc::now().timestamp_millis();
        let source = params.source;
        let record = SessionRecord {
            session_kind,
            id: session_id,
            provider_kind: params.provider_kind,
            bound_agent_id: params.bound_agent_id,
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

    pub(crate) async fn prepare_session_patch(
        &self,
        mut record: SessionRecord,
        patch: SessionPatch,
    ) -> TalosResult<PreparedSessionPatch> {
        Self::persisted_model_selection(&record)?;
        SessionConfigOverridePolicy::validate_conf(&record.conf)?;
        let patch = self.normalize_session_patch(&record, patch).await?;
        let expected = settings::settings(&record)?;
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
        if record.current_directory != previous_directory {
            self.validate_directory_change(&record).await?;
        }
        if let Some(conf) = patch.conf.as_ref() {
            SessionConfigOverridePolicy::validate_conf(conf)?;
            let native_override = conf.user_permission_mode.is_some()
                && Self::persisted_model_selection(&record)?
                    .agent_options
                    .is_some();
            if conf.model_selection.is_some() || native_override {
                let model_params = match record.bound_agent_id.as_deref() {
                    Some(agent_id) => agent_protocol::ModelListParams {
                        provider_kind: None,
                        agent_id: Some(agent_id.to_owned()),
                        refresh: false,
                    },
                    None => agent_protocol::ModelListParams {
                        provider_kind: Some(record.provider_kind),
                        agent_id: None,
                        refresh: false,
                    },
                };
                let catalog = self
                    .local_environment(talos_types::LOCAL_COMPUTER_ID, &record.user_id)
                    .await?
                    .list_models(
                        Self::environment_context(
                            &record.user_id,
                            Some(record.workspace_id.clone()),
                        ),
                        model_params,
                    )
                    .await?;
                Self::validate_permission_override(&catalog, conf.user_permission_mode)?;
                if let Some(selection) = &conf.model_selection {
                    talos_types::ModelListResponse::resolve_catalog_selection(
                        record.provider_kind,
                        catalog,
                        selection,
                    )?;
                }
            }
            record.conf = SessionConfigOverridePolicy::merge_conf(&record.conf, conf);
        }
        if self.execution_store.is_some() {
            let context = self.build_agent_session_context(&record.binding()).await?;
            if let Some(state) = self.read_session_execution_state(context).await? {
                state.into_idle_cursor()?;
            }
        }
        Ok(PreparedSessionPatch {
            expected,
            next: settings::settings(&record)?,
            record,
            pinned: patch.pinned,
            title: patch.title,
        })
    }

    pub(crate) async fn commit_session_patch(
        &self,
        prepared: PreparedSessionPatch,
    ) -> TalosResult<Option<super::PatchedSession>> {
        let PreparedSessionPatch {
            mut record,
            expected,
            next,
            pinned,
            title,
        } = prepared;
        let settings_changed = expected != next;
        let Some(pinned) = self
            .session_store
            .update_session_settings(&record.id, &expected, &next, pinned, title.as_deref())
            .await?
        else {
            return Ok(None);
        };
        record.pinned = pinned;
        Ok(Some(super::PatchedSession {
            record,
            settings_changed,
        }))
    }

    async fn validate_directory_change(&self, record: &SessionRecord) -> TalosResult<()> {
        let Some(check) = self
            .worktrees
            .as_ref()
            .and_then(|worktrees| worktrees.directory_change_check())
        else {
            if record.provider_kind != talos_types::AgentProviderKind::Kernel {
                return Err(TalosError::new(
                    talos_error::ErrorCode::ServiceUnavailable,
                    "Directory change validation is unavailable for this Agent Provider.",
                ));
            }
            return Ok(());
        };
        let scope = if let Some(store) = &self.execution_store {
            match store.session_scope(&record.id).await? {
                Some(scope) => scope,
                None => self.build_agent_session_context(&record.binding()).await?,
            }
        } else {
            self.build_agent_session_context(&record.binding()).await?
        };
        let target = match &record.current_directory {
            Some(path) => Some(path.clone()),
            None => match self.resolve_unbound_directory(record).await? {
                Some(path) => Some(
                    crate::workspace::worktree::target::canonicalize_existing_ancestor(&path)
                        .await?,
                ),
                None if !scope.workspace.root.as_os_str().is_empty() => Some(
                    crate::workspace::worktree::target::canonicalize_existing_ancestor(
                        &scope.workspace.root,
                    )
                    .await?,
                ),
                None => None,
            },
        };
        check(scope, target).await
    }
}
