//! Protocol adaptation for local execution management APIs.
use super::manager::{actor, Manager};
use agent_protocol::{
    AgentFuture, EnvironmentContext, NodeEnvironment, PluginChange, PluginInstall, PluginPrepared,
    PluginUpdate,
};
use std::path::PathBuf;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::*;

macro_rules! store_method {
    ($method:ident($params:ident) -> $result:ty) => {
        fn $method(
            &self,
            context: EnvironmentContext,
            params: agent_protocol::$params,
        ) -> AgentFuture<'_, TalosResult<$result>> {
            Box::pin(async move {
                self.execution_store()?
                    .$method(&actor(&context)?.user_id, params)
                    .await
            })
        }
    };
}

macro_rules! plugin_environment_method {
    ($method:ident($params:ty) -> $result:ty => sync $owner:ident) => {
        fn $method(
            &self,
            context: EnvironmentContext,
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
            context: EnvironmentContext,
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
impl NodeEnvironment for Manager {
    fn upload_file_stream(
        &self,
        context: EnvironmentContext,
        request: talos_types::FileUploadRequest,
        body: FileByteStream,
    ) -> AgentFuture<'_, TalosResult<talos_types::FileUploadResponse>> {
        Box::pin(async move { self.files()?.upload(&actor(&context)?, request, body).await })
    }

    fn read_file_content(
        &self,
        context: EnvironmentContext,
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
        context: EnvironmentContext,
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
        context: EnvironmentContext,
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
        context: EnvironmentContext,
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
        context: EnvironmentContext,
        params: FileDeleteRequest,
    ) -> AgentFuture<'_, TalosResult<FileDeleteResponse>> {
        Box::pin(async move {
            let actor = actor(&context)?;
            let files = self.files()?;
            files.delete(&actor, params).await
        })
    }
    fn read_file_range(
        &self,
        context: EnvironmentContext,
        params: ManagedFileRange,
    ) -> AgentFuture<'_, TalosResult<ManagedFileBytes>> {
        Box::pin(async move {
            let actor = actor(&context)?;
            let files = self.files()?;
            let end = params.offset.checked_add(params.limit).ok_or_else(|| {
                TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Invalid or expired file transfer.",
                )
            })?;
            let content = files
                .read_preview_range(&actor, &params.file_id, params.offset..end)
                .await?;
            if params.attachment
                && content.file.size_bytes
                    > files
                        .limits()
                        .max_turn_file_bytes
                        .min(files.limits().max_upload_bytes)
            {
                return Err(TalosError::new(
                    ErrorCode::AttachmentLimitExceeded,
                    "File exceeds the attachment byte limit.",
                ));
            }
            Ok(ManagedFileBytes {
                file: content.file,
                data: content.bytes,
            })
        })
    }

    fn session_activity(
        &self,
        context: EnvironmentContext,
        params: SessionActivityRequest,
    ) -> AgentFuture<'_, TalosResult<SessionActivityResponse>> {
        Box::pin(async move {
            actor(&context)?;
            let agents = self.agents()?;
            let key = talos_agent::ProviderInstanceKey::for_session(
                params.provider_kind,
                params.bound_agent_id.as_deref(),
            );
            let harness = agents.target_harnesses().harness(&key)?;
            let workspace = agents.workspace(&context, &key)?;
            let _source = if params.action == SessionActivityAction::NativeHistory {
                let owner = self.session_owner.as_ref().ok_or_else(|| {
                    TalosError::new(
                        ErrorCode::ServiceUnavailable,
                        "Execution runtime is unavailable.",
                    )
                })?;
                Some(owner.pin(&params.session_id)?)
            } else {
                None
            };
            harness
                .session_activity(
                    agent_protocol::AgentSessionContext {
                        provider_kind: params.provider_kind,
                        bound_agent_id: params.bound_agent_id,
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
        context: EnvironmentContext,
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
            self.execution_store()?.read_events(params).await
        })
    }
    fn read_execution_payload(
        &self,
        mut params: agent_protocol::AgentExecutionPayloadParams,
    ) -> AgentFuture<'_, TalosResult<agent_protocol::AgentExecutionPayloadResult>> {
        Box::pin(async move {
            params.session = self.history_scope(params.session).await?;
            self.execution_store()?.read_payload(params).await
        })
    }
    fn read_session_execution_state(
        &self,
        session: agent_protocol::AgentSessionContext,
    ) -> AgentFuture<'_, TalosResult<Option<agent_protocol::SessionExecutionState>>> {
        Box::pin(async move {
            let session = self.history_scope(session).await?;
            self.execution_store()?.execution_state(&session).await
        })
    }
    fn history_generation(
        &self,
        session: agent_protocol::AgentSessionContext,
    ) -> AgentFuture<'_, TalosResult<Option<u64>>> {
        Box::pin(async move {
            let session = self.history_scope(session).await?;
            self.execution_store()?.history_generation(&session).await
        })
    }

    fn list_agent_definitions(
        &self,
        context: EnvironmentContext,
    ) -> AgentFuture<'_, TalosResult<agent_protocol::AgentDefinitionListResult>> {
        Box::pin(async move {
            actor(&context)?;
            let definitions = self.agents()?;
            definitions.list(context).await
        })
    }

    fn read_agent_definition(
        &self,
        context: EnvironmentContext,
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
        context: EnvironmentContext,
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
        context: EnvironmentContext,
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
        context: EnvironmentContext,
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
        context: EnvironmentContext,
        params: DesktopSessionOpen,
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
        context: EnvironmentContext,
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
        context: EnvironmentContext,
        params: PluginChange,
    ) -> AgentFuture<'_, TalosResult<PluginPrepared>> {
        Box::pin(async move {
            actor(&context)?;
            self.plugins()?.prepare_plugin_change(context, params).await
        })
    }
    fn cancel_plugin_change(
        &self,
        context: EnvironmentContext,
        params: PluginPrepared,
    ) -> AgentFuture<'_, TalosResult<()>> {
        Box::pin(async move {
            actor(&context)?;
            self.plugins()?.cancel_plugin_change(context, params)
        })
    }
    fn install_plugin(
        &self,
        context: EnvironmentContext,
        params: PluginInstall,
    ) -> AgentFuture<'_, TalosResult<PluginInstallResponse>> {
        Box::pin(async move {
            actor(&context)?;
            self.plugins()?.commit_plugin_install(context, params).await
        })
    }
    fn update_plugin(
        &self,
        context: EnvironmentContext,
        params: PluginUpdate,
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
        context: EnvironmentContext,
        params: agent_protocol::McpAuthenticationStartParams,
    ) -> AgentFuture<'_, TalosResult<McpAuthenticationStartResponse>> {
        Box::pin(Manager::start_mcp_authentication(self, context, params))
    }
    fn complete_mcp_authentication(
        &self,
        context: EnvironmentContext,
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
        context: EnvironmentContext,
        params: ConfigGetRequest,
    ) -> AgentFuture<'_, TalosResult<ConfigResponse>> {
        Box::pin(async move {
            actor(&context)?;
            self.config()?.get_config(params)
        })
    }
    fn update_config(
        &self,
        context: EnvironmentContext,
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
                            provider_kind: Some(*provider_kind),
                            agent_id: None,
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
        context: EnvironmentContext,
        params: ConfigDeleteRequest,
    ) -> AgentFuture<'_, TalosResult<ConfigDeleteResponse>> {
        Box::pin(async move {
            actor(&context)?;
            self.config()?.delete_config(params)
        })
    }
    fn reload_config(
        &self,
        context: EnvironmentContext,
        params: ConfigReloadRequest,
    ) -> AgentFuture<'_, TalosResult<ConfigReloadResponse>> {
        Box::pin(async move {
            actor(&context)?;
            self.config()?.reload_config(params).await
        })
    }

    fn list_memory_files(
        &self,
        context: EnvironmentContext,
        params: MemoryFileListRequest,
    ) -> AgentFuture<'_, TalosResult<MemoryFileListResponse>> {
        self.workspace.list_memory_files(context, params)
    }
    fn read_memory_file(
        &self,
        context: EnvironmentContext,
        params: MemoryFileReadRequest,
    ) -> AgentFuture<'_, TalosResult<MemoryFileReadResponse>> {
        self.workspace.read_memory_file(context, params)
    }
    fn write_memory_file(
        &self,
        context: EnvironmentContext,
        params: MemoryFileWriteRequest,
    ) -> AgentFuture<'_, TalosResult<MemoryFileWriteResponse>> {
        self.workspace.write_memory_file(context, params)
    }
    fn search_memory(
        &self,
        context: EnvironmentContext,
        params: MemorySearchRequest,
    ) -> AgentFuture<'_, TalosResult<MemorySearchResponse>> {
        self.workspace.search_memory(context, params)
    }
    fn get_memory(
        &self,
        context: EnvironmentContext,
        params: MemoryGetRequest,
    ) -> AgentFuture<'_, TalosResult<MemoryGetResponse>> {
        self.workspace.get_memory(context, params)
    }
    fn list_skills(
        &self,
        context: EnvironmentContext,
        params: SkillsListRequest,
    ) -> AgentFuture<'_, TalosResult<SkillsListResponse>> {
        Box::pin(async move { self.skills(&context)?.list_with_request(params) })
    }
    fn refresh_skills(
        &self,
        context: EnvironmentContext,
        params: SkillsRefreshRequest,
    ) -> AgentFuture<'_, TalosResult<SkillsListResponse>> {
        Box::pin(async move { self.skills(&context)?.refresh_with_request(params) })
    }
    fn suggest_skills(
        &self,
        context: EnvironmentContext,
        params: SkillsSuggestRequest,
    ) -> AgentFuture<'_, TalosResult<SkillsSuggestResponse>> {
        Box::pin(async move { self.skills(&context)?.suggest_with_request(params) })
    }
    fn read_skill(
        &self,
        context: EnvironmentContext,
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
        context: EnvironmentContext,
        params: SkillsResolveRequest,
    ) -> AgentFuture<'_, TalosResult<SkillsResolveResponse>> {
        Box::pin(async move { self.skills(&context)?.resolve_with_request(params) })
    }

    fn list_workspace_docs(
        &self,
        context: EnvironmentContext,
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
        context: EnvironmentContext,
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
        context: EnvironmentContext,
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
        context: EnvironmentContext,
    ) -> AgentFuture<'_, TalosResult<WorkspaceInfoResponse>> {
        self.workspace.workspace_info(context)
    }
    fn list_models(
        &self,
        context: EnvironmentContext,
        params: agent_protocol::ModelListParams,
    ) -> AgentFuture<'_, TalosResult<ModelListResponse>> {
        Box::pin(async move {
            actor(&context)?;
            if params.provider_kind.is_some() && params.agent_id.is_some() {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Specify either providerKind or agentId, not both.",
                ));
            }
            if let Some(agent_id) = params.agent_id {
                if let Some(agents) = &self.definitions {
                    let key = talos_agent::ProviderInstanceKey::Agent(agent_id);
                    let harness = agents.catalog_harness(&key)?;
                    if let Some(catalog) = harness
                        .model_catalog(agents.workspace(&context, &key)?, params.refresh)
                        .await?
                    {
                        return Ok(catalog);
                    }
                }
                let config = self.snapshot();
                return ModelListResponse::configured(&config, None);
            }
            match params.provider_kind.unwrap_or(AgentProviderKind::Kernel) {
                AgentProviderKind::Kernel => {
                    if let Some(agents) = &self.definitions {
                        return agents
                            .provider_models(&context, AgentProviderKind::Kernel, params.refresh)
                            .await;
                    }
                    let config = self.snapshot();
                    ModelListResponse::configured(&config, None)
                }
                provider => {
                    self.definitions
                        .as_ref()
                        .ok_or_else(|| {
                            TalosError::new(
                                ErrorCode::ServiceUnavailable,
                                "Agent definitions unavailable",
                            )
                        })?
                        .provider_models(&context, provider, params.refresh)
                        .await
                }
            }
        })
    }
    fn preview_resource(
        &self,
        context: EnvironmentContext,
        params: PreviewResourceRequest,
    ) -> AgentFuture<'_, TalosResult<PreviewResourceResponse>> {
        self.workspace.preview_resource(context, params)
    }
    fn read_directory(
        &self,
        context: EnvironmentContext,
        params: FsDirectoryReadRequest,
    ) -> AgentFuture<'_, TalosResult<FsDirectorySnapshot>> {
        self.workspace.read_directory(context, params)
    }
    fn create_directory(
        &self,
        context: EnvironmentContext,
        params: FsDirectoryCreateRequest,
    ) -> AgentFuture<'_, TalosResult<FsDirectoryCreateResponse>> {
        self.workspace.create_directory(context, params)
    }
    fn git_checkout(
        &self,
        context: EnvironmentContext,
        directory: PathBuf,
    ) -> AgentFuture<'_, TalosResult<GitCheckoutResponse>> {
        self.workspace.git_checkout(context, directory)
    }
    fn worktree(
        &self,
        context: EnvironmentContext,
        request: talos_types::WorktreeRequest,
    ) -> AgentFuture<'_, TalosResult<agent_protocol::WorktreeUpdateStream>> {
        self.workspace.worktree(context, request)
    }
    store_method!(session_timeline(SessionTimelineRequest) -> agent_protocol::SessionTimeline);
    store_method!(command_replay(CommandReplayRequest) -> agent_protocol::CommandReplay);
    store_method!(read_profile(ProfileRequest) -> talos_types::ProfileReadResponse);
    store_method!(retain_profile(ProfileRetentionRequest) -> agent_protocol::ProfileRetentionResponse);

    fn project_status(
        &self,
        context: EnvironmentContext,
        directory: PathBuf,
    ) -> AgentFuture<'_, TalosResult<ProjectStatus>> {
        self.workspace.project_status(context, directory)
    }
    fn validate_project_directory(
        &self,
        context: EnvironmentContext,
        directory: PathBuf,
    ) -> AgentFuture<'_, TalosResult<PathBuf>> {
        self.workspace
            .validate_project_directory(context, directory)
    }
}
