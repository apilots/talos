//! Protocol adaptation for Worker-owned management APIs.
use super::*;
mod managed_files;
use agent_protocol::{
    AgentFuture, WorkerEnvironment, WorkerPluginChange, WorkerPluginInstall, WorkerPluginPrepared,
    WorkerPluginUpdate,
};
pub(super) use managed_files::Uploads;
use talos_types::*;

macro_rules! plugin_environment_method {
    ($method:ident($params:ty) -> $result:ty => sync $owner:ident) => {
        fn $method(
            &self,
            context: WorkerEnvironmentContext,
            params: $params,
        ) -> AgentFuture<'_, TalosResult<$result>> {
            Box::pin(async move {
                actor(&context)?;
                self.plugins()?.$owner(params)
            })
        }
    };
    ($method:ident($params:ty) -> $result:ty => async $owner:ident) => {
        fn $method(
            &self,
            context: WorkerEnvironmentContext,
            params: $params,
        ) -> AgentFuture<'_, TalosResult<$result>> {
            Box::pin(async move {
                actor(&context)?;
                self.plugins()?.$owner(params).await
            })
        }
    };
}
use agent_protocol::managed_files::*;
impl WorkerEnvironment for Manager {
    fn upload_file_stream(
        &self,
        context: WorkerEnvironmentContext,
        request: talos_types::FileUploadRequest,
        body: FileByteStream,
    ) -> AgentFuture<'_, TalosResult<talos_types::FileUploadResponse>> {
        Box::pin(async move { self.files()?.upload(&actor(&context)?, request, body).await })
    }

    fn read_file_content(
        &self,
        context: WorkerEnvironmentContext,
        request: talos_types::FileReadRequest,
        max_bytes: u64,
    ) -> AgentFuture<'_, TalosResult<FileContent>> {
        Box::pin(async move {
            self.files()?
                .read_content(&actor(&context)?, request, max_bytes)
                .await
        })
    }

    fn list_files(
        &self,
        context: WorkerEnvironmentContext,
        params: ManagedFileQuery,
    ) -> AgentFuture<'_, TalosResult<FileListResponse>> {
        Box::pin(async move {
            let actor = actor(&context)?;
            let files = self.files()?;
            files.list(&actor, params.request).await
        })
    }
    fn read_file(
        &self,
        context: WorkerEnvironmentContext,
        params: FileReadRequest,
    ) -> AgentFuture<'_, TalosResult<FileInfo>> {
        Box::pin(async move {
            let actor = actor(&context)?;
            let files = self.files()?;
            Ok(files.read(&actor, params).await?.file)
        })
    }
    fn update_file(
        &self,
        context: WorkerEnvironmentContext,
        params: FileUpdateRequest,
    ) -> AgentFuture<'_, TalosResult<FileInfo>> {
        Box::pin(async move {
            let actor = actor(&context)?;
            let files = self.files()?;
            Ok(files.update(&actor, params).await?.file)
        })
    }
    fn delete_file(
        &self,
        context: WorkerEnvironmentContext,
        params: FileDeleteRequest,
    ) -> AgentFuture<'_, TalosResult<FileDeleteResponse>> {
        Box::pin(async move {
            let actor = actor(&context)?;
            let files = self.files()?;
            files.delete(&actor, params).await
        })
    }
    fn check_project_files(
        &self,
        context: WorkerEnvironmentContext,
        params: ManagedFileProject,
    ) -> AgentFuture<'_, TalosResult<()>> {
        Box::pin(async move {
            let _ = actor(&context)?;
            let files = self.files()?;
            files.ensure_project_has_no_files(&params.project_id).await
        })
    }
    fn read_file_range(
        &self,
        context: WorkerEnvironmentContext,
        params: ManagedFileRange,
    ) -> AgentFuture<'_, TalosResult<ManagedFileBytes>> {
        Box::pin(async move {
            let actor = actor(&context)?;
            let files = self.files()?;
            managed_files::read(files, &actor, params).await
        })
    }
    fn begin_file_upload(
        &self,
        context: WorkerEnvironmentContext,
        params: FileUploadRequest,
    ) -> AgentFuture<'_, TalosResult<ManagedFileTicket>> {
        Box::pin(async move {
            let actor = actor(&context)?;
            let files = self.files()?;
            self.uploads.begin(files.clone(), actor, params)
        })
    }
    fn write_file_chunk(
        &self,
        context: WorkerEnvironmentContext,
        params: ManagedFileChunk,
    ) -> AgentFuture<'_, TalosResult<()>> {
        Box::pin(async move {
            let actor = actor(&context)?;

            self.uploads.write(&actor, params).await
        })
    }
    fn finish_file_upload(
        &self,
        context: WorkerEnvironmentContext,
        params: ManagedFileFinish,
    ) -> AgentFuture<'_, TalosResult<ManagedFileFinished>> {
        Box::pin(async move {
            let actor = actor(&context)?;

            self.uploads.finish(&actor, params).await
        })
    }

    fn session_activity(
        &self,
        context: WorkerEnvironmentContext,
        params: SessionActivityRequest,
    ) -> AgentFuture<'_, TalosResult<SessionActivityResponse>> {
        Box::pin(async move {
            actor(&context)?;
            let agents = self.agents()?;
            let harness = agents.router().harness(&params.agent_id)?;
            let workspace = agents.workspace(&context, &params.agent_id)?;
            let _source = if params.action == SessionActivityAction::NativeHistory {
                let owner = self.session_owner.as_ref().ok_or_else(|| {
                    TalosError::new(
                        ErrorCode::ServiceUnavailable,
                        "Worker execution is unavailable.",
                    )
                })?;
                Some(owner.pin(&params.session_id)?)
            } else {
                None
            };
            harness
                .session_activity(
                    agent_protocol::AgentSessionContext {
                        agent_id: params.agent_id,
                        session_id: params.session_id,
                        workspace,
                        definition: None,
                    },
                    params.action,
                )
                .await
        })
    }

    fn list_agent_providers(
        &self,
        context: WorkerEnvironmentContext,
    ) -> AgentFuture<'_, TalosResult<AgentProviderListResponse>> {
        Box::pin(async move {
            actor(&context)?;
            Ok(AgentProviderListResponse {
                data: [
                    AgentProviderKind::Kernel,
                    AgentProviderKind::Codex,
                    AgentProviderKind::Antigravity,
                    AgentProviderKind::Pi,
                    AgentProviderKind::Claude,
                ]
                .into_iter()
                .map(|provider_kind| {
                    // Server-only environments expose the kernel catalog without Agent management.
                    let unavailable_reason = match &self.definitions {
                        Some(agents) => agents.unavailable_reason(provider_kind),
                        None if provider_kind == AgentProviderKind::Kernel => None,
                        None => Some(AgentProviderUnavailableReason::NotBundled),
                    };
                    AgentProviderAvailability {
                        provider_kind,
                        available: unavailable_reason.is_none(),
                        unavailable_reason,
                    }
                })
                .collect(),
            })
        })
    }

    fn read_session_events(
        &self,
        mut params: agent_protocol::AgentSessionEventsParams,
    ) -> AgentFuture<'_, TalosResult<agent_protocol::AgentSessionEventsResult>> {
        Box::pin(async move {
            params.session = self.history_scope(params.session).await?;
            self.execution_history()?.read_events(params).await
        })
    }
    fn read_execution_payload(
        &self,
        mut params: agent_protocol::AgentExecutionPayloadParams,
    ) -> AgentFuture<'_, TalosResult<agent_protocol::AgentExecutionPayloadResult>> {
        Box::pin(async move {
            params.session = self.history_scope(params.session).await?;
            self.execution_history()?.read_payload(params).await
        })
    }
    fn read_session_execution_state(
        &self,
        session: agent_protocol::AgentSessionContext,
    ) -> AgentFuture<'_, TalosResult<Option<agent_protocol::SessionExecutionState>>> {
        Box::pin(async move {
            let session = self.history_scope(session).await?;
            self.execution_history()?.execution_state(&session).await
        })
    }

    fn list_agent_definitions(
        &self,
        context: WorkerEnvironmentContext,
    ) -> AgentFuture<'_, TalosResult<agent_protocol::AgentDefinitionListResult>> {
        Box::pin(async move {
            actor(&context)?;
            let definitions = self.agents()?;
            definitions.list(context).await
        })
    }

    fn read_agent_definition(
        &self,
        context: WorkerEnvironmentContext,
        params: agent_protocol::AgentDefinitionReadParams,
    ) -> AgentFuture<'_, TalosResult<talos_types::AgentDefinitionInfo>> {
        Box::pin(async move {
            actor(&context)?;
            let definitions = self.agents()?;
            definitions.read(context, params).await
        })
    }

    fn create_agent_definition(
        &self,
        context: WorkerEnvironmentContext,
        params: agent_protocol::AgentDefinitionCreateParams,
    ) -> AgentFuture<'_, TalosResult<talos_types::AgentDefinitionInfo>> {
        Box::pin(async move {
            actor(&context)?;
            let definitions = self.agents()?;
            definitions.create(context, params).await
        })
    }

    fn update_agent_definition(
        &self,
        context: WorkerEnvironmentContext,
        params: agent_protocol::AgentDefinitionUpdateParams,
    ) -> AgentFuture<'_, TalosResult<talos_types::AgentDefinitionInfo>> {
        Box::pin(async move {
            actor(&context)?;
            let definitions = self.agents()?;
            definitions.update(context, params).await
        })
    }

    fn delete_agent_definition(
        &self,
        context: WorkerEnvironmentContext,
        params: agent_protocol::AgentDefinitionDeleteParams,
    ) -> AgentFuture<'_, TalosResult<()>> {
        Box::pin(async move {
            actor(&context)?;
            let definitions = self.agents()?;
            definitions.delete(context, params).await
        })
    }

    fn desktop_open(
        &self,
        context: WorkerEnvironmentContext,
        params: WorkerDesktopOpen,
    ) -> AgentFuture<'_, TalosResult<()>> {
        Box::pin(async move {
            actor(&context)?;
            self.browser
                .as_ref()
                .ok_or_else(|| {
                    TalosError::new(
                        ErrorCode::ServiceUnavailable,
                        "Browser is unavailable on this Computer.",
                    )
                })?
                .open_desktop(context.user_id, params)
                .await
        })
    }

    fn browser(
        &self,
        context: WorkerEnvironmentContext,
        params: BrowserRequest,
    ) -> AgentFuture<'_, TalosResult<BrowserSnapshot>> {
        Box::pin(async move {
            actor(&context)?;
            self.browser
                .as_ref()
                .ok_or_else(|| {
                    TalosError::new(
                        ErrorCode::ServiceUnavailable,
                        "Browser is unavailable on this Computer.",
                    )
                })?
                .operate(context.user_id.clone(), params.operation)
                .await
        })
    }
    plugin_environment_method!(list_plugin_sources(PluginSourceListRequest) -> PluginSourceListResponse => sync list_sources);
    plugin_environment_method!(add_plugin_source(PluginSourceAddRequest) -> PluginSourceAddResponse => sync add_source);
    plugin_environment_method!(refresh_plugin_source(PluginSourceRefreshRequest) -> PluginSourceRefreshResponse => sync refresh_source);
    plugin_environment_method!(remove_plugin_source(PluginSourceRemoveRequest) -> PluginSourceRemoveResponse => sync remove_source);
    plugin_environment_method!(search_plugins(PluginSearchRequest) -> PluginSearchResponse => sync search);
    plugin_environment_method!(list_plugins(PluginListRequest) -> PluginListResponse => sync list_plugins);
    plugin_environment_method!(read_plugin(PluginReadRequest) -> PluginReadResponse => sync read);
    fn prepare_plugin_change(
        &self,
        context: WorkerEnvironmentContext,
        params: WorkerPluginChange,
    ) -> AgentFuture<'_, TalosResult<WorkerPluginPrepared>> {
        Box::pin(async move {
            actor(&context)?;
            self.plugins()?.prepare_plugin_change(context, params).await
        })
    }
    fn cancel_plugin_change(
        &self,
        context: WorkerEnvironmentContext,
        params: WorkerPluginPrepared,
    ) -> AgentFuture<'_, TalosResult<()>> {
        Box::pin(async move {
            actor(&context)?;
            self.plugins()?.cancel_plugin_change(context, params)
        })
    }
    fn install_plugin(
        &self,
        context: WorkerEnvironmentContext,
        params: WorkerPluginInstall,
    ) -> AgentFuture<'_, TalosResult<PluginInstallResponse>> {
        Box::pin(async move {
            actor(&context)?;
            self.plugins()?.commit_plugin_install(context, params).await
        })
    }
    fn update_plugin(
        &self,
        context: WorkerEnvironmentContext,
        params: WorkerPluginUpdate,
    ) -> AgentFuture<'_, TalosResult<PluginUpdateResponse>> {
        Box::pin(async move {
            actor(&context)?;
            self.plugins()?.commit_plugin_update(context, params).await
        })
    }
    plugin_environment_method!(uninstall_plugin(PluginUninstallRequest) -> PluginUninstallResponse => async uninstall);
    plugin_environment_method!(enable_plugin(PluginEnableRequest) -> PluginEnableResponse => async enable);
    plugin_environment_method!(disable_plugin(PluginDisableRequest) -> PluginDisableResponse => async disable);
    plugin_environment_method!(list_mcp_servers(McpServerListRequest) -> McpServerListResponse => sync list_mcp_servers);
    plugin_environment_method!(read_mcp_authentication(McpAuthenticationReadRequest) -> McpAuthenticationResponse => sync read_mcp_authentication);
    plugin_environment_method!(update_mcp_credentials(McpCredentialsUpdateRequest) -> McpAuthenticationResponse => async update_mcp_credentials);
    plugin_environment_method!(import_mcp_server(McpServerImportRequest) -> PluginInstallResponse => async import_mcp_server);
    fn start_mcp_authentication(
        &self,
        context: WorkerEnvironmentContext,
        params: agent_protocol::McpAuthenticationStartParams,
    ) -> AgentFuture<'_, TalosResult<McpAuthenticationStartResponse>> {
        Box::pin(Manager::start_mcp_authentication(self, context, params))
    }
    fn complete_mcp_authentication(
        &self,
        context: WorkerEnvironmentContext,
        params: agent_protocol::McpAuthenticationCallbackParams,
    ) -> AgentFuture<'_, TalosResult<McpAuthenticationResponse>> {
        Box::pin(async move {
            actor(&context)?;
            self.plugins()?
                .complete_mcp_authentication(&context.user_id, params)
                .await
        })
    }

    fn get_config(
        &self,
        context: WorkerEnvironmentContext,
        params: ConfigGetRequest,
    ) -> AgentFuture<'_, TalosResult<ConfigResponse>> {
        Box::pin(async move {
            actor(&context)?;
            self.config()?.get_config(params)
        })
    }
    fn update_config(
        &self,
        context: WorkerEnvironmentContext,
        params: ConfigUpdateRequest,
    ) -> AgentFuture<'_, TalosResult<ConfigResponse>> {
        Box::pin(async move {
            actor(&context)?;
            if let ConfigValue::AgentProviders {
                provider_kind,
                defaults: Some(defaults),
            } = &params.value
            {
                let catalog = self
                    .list_models(
                        context,
                        agent_protocol::ModelListParams {
                            agent_id: None,
                            provider_kind: Some(*provider_kind),
                            refresh: false,
                        },
                    )
                    .await?;
                defaults.validate(&catalog)?;
            }
            self.config()?.update_config(params).await
        })
    }
    fn delete_config(
        &self,
        context: WorkerEnvironmentContext,
        params: ConfigDeleteRequest,
    ) -> AgentFuture<'_, TalosResult<ConfigDeleteResponse>> {
        Box::pin(async move {
            actor(&context)?;
            self.config()?.delete_config(params)
        })
    }
    fn reload_config(
        &self,
        context: WorkerEnvironmentContext,
        params: ConfigReloadRequest,
    ) -> AgentFuture<'_, TalosResult<ConfigReloadResponse>> {
        Box::pin(async move {
            actor(&context)?;
            self.config()?.reload_config(params).await
        })
    }

    fn list_memory_files(
        &self,
        context: WorkerEnvironmentContext,
        params: MemoryFileListRequest,
    ) -> AgentFuture<'_, TalosResult<MemoryFileListResponse>> {
        self.workspace.list_memory_files(context, params)
    }
    fn read_memory_file(
        &self,
        context: WorkerEnvironmentContext,
        params: MemoryFileReadRequest,
    ) -> AgentFuture<'_, TalosResult<MemoryFileReadResponse>> {
        self.workspace.read_memory_file(context, params)
    }
    fn write_memory_file(
        &self,
        context: WorkerEnvironmentContext,
        params: MemoryFileWriteRequest,
    ) -> AgentFuture<'_, TalosResult<MemoryFileWriteResponse>> {
        self.workspace.write_memory_file(context, params)
    }
    fn search_memory(
        &self,
        context: WorkerEnvironmentContext,
        params: MemorySearchRequest,
    ) -> AgentFuture<'_, TalosResult<MemorySearchResponse>> {
        self.workspace.search_memory(context, params)
    }
    fn get_memory(
        &self,
        context: WorkerEnvironmentContext,
        params: MemoryGetRequest,
    ) -> AgentFuture<'_, TalosResult<MemoryGetResponse>> {
        self.workspace.get_memory(context, params)
    }
    fn list_skills(
        &self,
        context: WorkerEnvironmentContext,
        params: SkillsListRequest,
    ) -> AgentFuture<'_, TalosResult<SkillsListResponse>> {
        Box::pin(async move { self.skills(&context)?.list_with_request(params) })
    }
    fn refresh_skills(
        &self,
        context: WorkerEnvironmentContext,
        params: SkillsRefreshRequest,
    ) -> AgentFuture<'_, TalosResult<SkillsListResponse>> {
        Box::pin(async move { self.skills(&context)?.refresh_with_request(params) })
    }
    fn suggest_skills(
        &self,
        context: WorkerEnvironmentContext,
        params: SkillsSuggestRequest,
    ) -> AgentFuture<'_, TalosResult<SkillsSuggestResponse>> {
        Box::pin(async move { self.skills(&context)?.suggest_with_request(params) })
    }
    fn read_skill(
        &self,
        context: WorkerEnvironmentContext,
        params: SkillsReadRequest,
    ) -> AgentFuture<'_, TalosResult<SkillsReadResponse>> {
        Box::pin(async move {
            Ok(SkillsReadResponse {
                document: self.skills(&context)?.read_with_request(params)?,
            })
        })
    }
    fn resolve_skills(
        &self,
        context: WorkerEnvironmentContext,
        params: SkillsResolveRequest,
    ) -> AgentFuture<'_, TalosResult<SkillsResolveResponse>> {
        Box::pin(async move { self.skills(&context)?.resolve_with_request(params) })
    }

    fn list_workspace_docs(
        &self,
        context: WorkerEnvironmentContext,
        params: WorkspaceDocListRequest,
    ) -> AgentFuture<'_, TalosResult<WorkspaceDocListResponse>> {
        Box::pin(async move {
            self.workspace_docs(&context, params.agent_id.as_deref())?
                .list_docs_with_request(&actor(&context)?, params)
                .await
        })
    }
    fn read_workspace_doc(
        &self,
        context: WorkerEnvironmentContext,
        params: WorkspaceDocReadRequest,
    ) -> AgentFuture<'_, TalosResult<WorkspaceDocReadResponse>> {
        Box::pin(async move {
            Ok(WorkspaceDocReadResponse {
                doc: self
                    .workspace_docs(&context, params.agent_id.as_deref())?
                    .read_doc_with_request(&actor(&context)?, params)
                    .await?,
            })
        })
    }
    fn write_workspace_doc(
        &self,
        context: WorkerEnvironmentContext,
        params: WorkspaceDocWriteRequest,
    ) -> AgentFuture<'_, TalosResult<WorkspaceDocWriteResponse>> {
        Box::pin(async move {
            Ok(WorkspaceDocWriteResponse {
                doc: self
                    .workspace_docs(&context, params.agent_id.as_deref())?
                    .write_doc_with_request(&actor(&context)?, params)
                    .await?,
            })
        })
    }

    fn workspace_info(
        &self,
        context: WorkerEnvironmentContext,
    ) -> AgentFuture<'_, TalosResult<WorkspaceInfoResponse>> {
        self.workspace.workspace_info(context)
    }
    fn list_models(
        &self,
        context: WorkerEnvironmentContext,
        params: agent_protocol::ModelListParams,
    ) -> AgentFuture<'_, TalosResult<ModelListResponse>> {
        Box::pin(async move {
            actor(&context)?;
            if let Some(kind) = params.provider_kind {
                if params.agent_id.is_some() {
                    return Err(TalosError::new(
                        ErrorCode::InvalidRequest,
                        "Select either an Agent or a Provider",
                    ));
                }
                if kind != AgentProviderKind::Kernel {
                    return self
                        .definitions
                        .as_ref()
                        .ok_or_else(|| {
                            TalosError::new(
                                ErrorCode::ServiceUnavailable,
                                "Agent definitions unavailable",
                            )
                        })?
                        .provider_models(&context, kind, params.refresh)
                        .await;
                }
            }
            if let (Some(id), Some(agents)) = (params.agent_id, &self.definitions) {
                let harness = agents.catalog_harness(&id)?;
                if let Some(catalog) = harness
                    .model_catalog(agents.workspace(&context, &id)?, params.refresh)
                    .await?
                {
                    return Ok(catalog);
                }
            }
            let config = self.snapshot();
            ModelListResponse::configured(&config, None)
        })
    }
    fn preview_resource(
        &self,
        context: WorkerEnvironmentContext,
        params: WorkerPreviewRequest,
    ) -> AgentFuture<'_, TalosResult<WorkerPreviewResponse>> {
        self.workspace.preview_resource(context, params)
    }
    fn read_directory(
        &self,
        context: WorkerEnvironmentContext,
        params: FsDirectoryReadRequest,
    ) -> AgentFuture<'_, TalosResult<FsDirectorySnapshot>> {
        self.workspace.read_directory(context, params)
    }
    fn create_directory(
        &self,
        context: WorkerEnvironmentContext,
        params: FsDirectoryCreateRequest,
    ) -> AgentFuture<'_, TalosResult<FsDirectoryCreateResponse>> {
        self.workspace.create_directory(context, params)
    }
    fn git_checkout(
        &self,
        context: WorkerEnvironmentContext,
        directory: PathBuf,
    ) -> AgentFuture<'_, TalosResult<GitCheckoutResponse>> {
        self.workspace.git_checkout(context, directory)
    }
    fn worktree(
        &self,
        context: WorkerEnvironmentContext,
        request: talos_types::WorktreeRequest,
    ) -> AgentFuture<'_, TalosResult<agent_protocol::WorktreeUpdateStream>> {
        self.workspace.worktree(context, request)
    }
    fn import_handoff(
        &self,
        context: WorkerEnvironmentContext,
        batch: agent_protocol::HandoffBatch,
    ) -> AgentFuture<'_, TalosResult<agent_protocol::HandoffReceipt>> {
        Box::pin(async move {
            self.execution_history()?
                .import_handoff(&actor(&context)?.user_id, batch)
                .await
        })
    }

    fn list_session_displays(
        &self,
        context: WorkerEnvironmentContext,
        params: agent_protocol::SessionDisplayQuery,
    ) -> AgentFuture<'_, TalosResult<agent_protocol::SessionDisplayPage>> {
        Box::pin(async move {
            self.execution_history()?
                .list_session_displays(&actor(&context)?.user_id, params)
                .await
        })
    }

    fn list_project_details(
        &self,
        context: WorkerEnvironmentContext,
        params: agent_protocol::ProjectListQuery,
    ) -> AgentFuture<'_, TalosResult<agent_protocol::ProjectDetailsList>> {
        Box::pin(async move {
            self.execution_history()?
                .list_project_details(&actor(&context)?.user_id, params.ids)
                .await
        })
    }

    fn session_display(
        &self,
        context: WorkerEnvironmentContext,
        params: agent_protocol::SessionDisplayRequest,
    ) -> AgentFuture<'_, TalosResult<agent_protocol::SessionDisplay>> {
        Box::pin(async move {
            self.execution_history()?
                .session_display(&actor(&context)?.user_id, params)
                .await
        })
    }

    fn session_timeline(
        &self,
        context: WorkerEnvironmentContext,
        params: agent_protocol::SessionTimelineRequest,
    ) -> AgentFuture<'_, TalosResult<agent_protocol::SessionTimeline>> {
        Box::pin(async move {
            self.execution_history()?
                .session_timeline(&actor(&context)?.user_id, params)
                .await
        })
    }

    fn agent_presentation(
        &self,
        context: WorkerEnvironmentContext,
        params: agent_protocol::AgentPresentationRequest,
    ) -> AgentFuture<'_, TalosResult<agent_protocol::AgentPresentationResult>> {
        Box::pin(async move {
            talos_config::validate_agent_id(&params.agent_id)?;
            self.execution_history()?
                .agent_presentation(&actor(&context)?.user_id, params)
                .await
        })
    }

    fn import_project(
        &self,
        context: WorkerEnvironmentContext,
        params: agent_protocol::ProjectDetails,
    ) -> AgentFuture<'_, TalosResult<agent_protocol::ProjectDetails>> {
        Box::pin(async move {
            self.execution_history()?
                .import_project(&actor(&context)?.user_id, params)
                .await
        })
    }

    fn read_project(
        &self,
        context: WorkerEnvironmentContext,
        params: agent_protocol::ProjectKey,
    ) -> AgentFuture<'_, TalosResult<agent_protocol::ProjectDetails>> {
        Box::pin(async move {
            self.execution_history()?
                .read_project(&actor(&context)?.user_id, &params.project_id)
                .await
        })
    }

    fn rename_project(
        &self,
        context: WorkerEnvironmentContext,
        params: agent_protocol::ProjectRename,
    ) -> AgentFuture<'_, TalosResult<agent_protocol::ProjectDetails>> {
        Box::pin(async move {
            self.execution_history()?
                .rename_project(&actor(&context)?.user_id, &params.project_id, &params.name)
                .await
        })
    }

    fn retire_project(
        &self,
        context: WorkerEnvironmentContext,
        params: agent_protocol::ProjectKey,
    ) -> AgentFuture<'_, TalosResult<()>> {
        Box::pin(async move {
            self.execution_history()?
                .retire_project(&actor(&context)?.user_id, &params.project_id)
                .await
        })
    }

    fn project_status(
        &self,
        context: WorkerEnvironmentContext,
        directory: PathBuf,
    ) -> AgentFuture<'_, TalosResult<ProjectStatus>> {
        self.workspace.project_status(context, directory)
    }
    fn validate_project_directory(
        &self,
        context: WorkerEnvironmentContext,
        directory: PathBuf,
    ) -> AgentFuture<'_, TalosResult<PathBuf>> {
        self.workspace
            .validate_project_directory(context, directory)
    }
}
