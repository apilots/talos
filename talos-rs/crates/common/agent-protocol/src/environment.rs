use crate::{AgentFuture, AgentResult};

#[macro_export]
macro_rules! for_each_submit_rpc {
    ($cb:ident) => {
        $cb! {
            // Skills
            (list_skills, (talos_types::SkillsListRequest), talos_types::SkillsListResponse, (|_: &talos_types::SkillsListRequest| false))
            (refresh_skills, (talos_types::SkillsRefreshRequest), talos_types::SkillsListResponse, (|_: &talos_types::SkillsRefreshRequest| false))
            (suggest_skills, (talos_types::SkillsSuggestRequest), talos_types::SkillsSuggestResponse, (|_: &talos_types::SkillsSuggestRequest| false))
            (read_skill, (talos_types::SkillsReadRequest), talos_types::SkillsReadResponse, (|_: &talos_types::SkillsReadRequest| false))
            (resolve_skills, (talos_types::SkillsResolveRequest), talos_types::SkillsResolveResponse, (|_: &talos_types::SkillsResolveRequest| false))
            // Browser
            (browser, (talos_types::BrowserRequest), talos_types::BrowserSnapshot, (|_: &talos_types::BrowserRequest| false))
            // Plugins
            (list_plugin_sources, (talos_types::PluginSourceListRequest), talos_types::PluginSourceListResponse, (|_: &talos_types::PluginSourceListRequest| false))
            (add_plugin_source, (talos_types::PluginSourceAddRequest), talos_types::PluginSourceAddResponse, (|_: &talos_types::PluginSourceAddRequest| false))
            (refresh_plugin_source, (talos_types::PluginSourceRefreshRequest), talos_types::PluginSourceRefreshResponse, (|_: &talos_types::PluginSourceRefreshRequest| false))
            (remove_plugin_source, (talos_types::PluginSourceRemoveRequest), talos_types::PluginSourceRemoveResponse, (|_: &talos_types::PluginSourceRemoveRequest| false))
            (search_plugins, (talos_types::PluginSearchRequest), talos_types::PluginSearchResponse, (|_: &talos_types::PluginSearchRequest| false))
            (list_plugins, (talos_types::PluginListRequest), talos_types::PluginListResponse, (|_: &talos_types::PluginListRequest| false))
            (read_plugin, (talos_types::PluginReadRequest), talos_types::PluginReadResponse, (|_: &talos_types::PluginReadRequest| false))
            (prepare_plugin_change, ($crate::WorkerPluginChange), $crate::WorkerPluginPrepared, (|_: &$crate::WorkerPluginChange| false))
            (cancel_plugin_change, ($crate::WorkerPluginPrepared), (), (|_: &$crate::WorkerPluginPrepared| false))
            (install_plugin, ($crate::WorkerPluginInstall), talos_types::PluginInstallResponse, (|_: &$crate::WorkerPluginInstall| false))
            (update_plugin, ($crate::WorkerPluginUpdate), talos_types::PluginUpdateResponse, (|_: &$crate::WorkerPluginUpdate| false))
            (uninstall_plugin, (talos_types::PluginUninstallRequest), talos_types::PluginUninstallResponse, (|_: &talos_types::PluginUninstallRequest| false))
            (enable_plugin, (talos_types::PluginEnableRequest), talos_types::PluginEnableResponse, (|_: &talos_types::PluginEnableRequest| false))
            (disable_plugin, (talos_types::PluginDisableRequest), talos_types::PluginDisableResponse, (|_: &talos_types::PluginDisableRequest| false))
            (list_mcp_servers, (talos_types::McpServerListRequest), talos_types::McpServerListResponse, (|_: &talos_types::McpServerListRequest| false))
            (read_mcp_authentication, (talos_types::McpAuthenticationReadRequest), talos_types::McpAuthenticationResponse, (|_: &talos_types::McpAuthenticationReadRequest| false))
            (update_mcp_credentials, (talos_types::McpCredentialsUpdateRequest), talos_types::McpAuthenticationResponse, (|_: &talos_types::McpCredentialsUpdateRequest| false))
            (import_mcp_server, (talos_types::McpServerImportRequest), talos_types::PluginInstallResponse, (|_: &talos_types::McpServerImportRequest| false))
            (start_mcp_authentication, ($crate::McpAuthenticationStartParams), talos_types::McpAuthenticationStartResponse, (|_: &$crate::McpAuthenticationStartParams| false))
            (complete_mcp_authentication, ($crate::McpAuthenticationCallbackParams), talos_types::McpAuthenticationResponse, (|_: &$crate::McpAuthenticationCallbackParams| false))
            // Environment
            (workspace_info, (), talos_types::WorkspaceInfoResponse, (|_: &()| false))
            (list_models, ($crate::ModelListParams), talos_types::ModelListResponse, (|_: &$crate::ModelListParams| false))
            (read_directory, (talos_types::FsDirectoryReadRequest), talos_types::FsDirectorySnapshot, (|_: &talos_types::FsDirectoryReadRequest| false))
            (create_directory, (talos_types::FsDirectoryCreateRequest), talos_types::FsDirectoryCreateResponse, (|_: &talos_types::FsDirectoryCreateRequest| false))
            (project_status, (std::path::PathBuf), talos_types::ProjectStatus, (|_: &std::path::PathBuf| false))
            (validate_project_directory, (std::path::PathBuf), std::path::PathBuf, (|_: &std::path::PathBuf| false))
            (list_workspace_docs, (talos_types::WorkspaceDocListRequest), talos_types::WorkspaceDocListResponse, (|_: &talos_types::WorkspaceDocListRequest| false))
            (read_workspace_doc, (talos_types::WorkspaceDocReadRequest), talos_types::WorkspaceDocReadResponse, (|_: &talos_types::WorkspaceDocReadRequest| false))
            (write_workspace_doc, (talos_types::WorkspaceDocWriteRequest), talos_types::WorkspaceDocWriteResponse, (|_: &talos_types::WorkspaceDocWriteRequest| false))
            (preview_resource, (talos_types::WorkerPreviewRequest), talos_types::WorkerPreviewResponse, (|_: &talos_types::WorkerPreviewRequest| false))
            (git_checkout, (std::path::PathBuf), talos_types::GitCheckoutResponse, (|_: &std::path::PathBuf| false))
            (list_agent_definitions, (), $crate::AgentDefinitionListResult, (|_: &()| false))
            (read_agent_definition, ($crate::AgentDefinitionReadParams), talos_types::AgentDefinitionInfo, (|_: &$crate::AgentDefinitionReadParams| false))
            (create_agent_definition, ($crate::AgentDefinitionCreateParams), talos_types::AgentDefinitionInfo, (|_: &$crate::AgentDefinitionCreateParams| false))
            (update_agent_definition, ($crate::AgentDefinitionUpdateParams), talos_types::AgentDefinitionInfo, (|_: &$crate::AgentDefinitionUpdateParams| false))
            (delete_agent_definition, ($crate::AgentDefinitionDeleteParams), (), (|_: &$crate::AgentDefinitionDeleteParams| false))
            (list_agent_providers, (), talos_types::AgentProviderListResponse, (|_: &()| false))
            (session_activity, (talos_types::SessionActivityRequest), talos_types::SessionActivityResponse, (|_: &talos_types::SessionActivityRequest| false))
            (import_project, ($crate::ProjectDetails), $crate::ProjectDetails, (|_: &$crate::ProjectDetails| false))
            (read_project, ($crate::ProjectKey), $crate::ProjectDetails, (|_: &$crate::ProjectKey| false))
            (rename_project, ($crate::ProjectRename), $crate::ProjectDetails, (|_: &$crate::ProjectRename| false))
            (retire_project, ($crate::ProjectKey), (), (|_: &$crate::ProjectKey| false))
            (agent_presentation, ($crate::AgentPresentationRequest), $crate::AgentPresentationResult, (|_: &$crate::AgentPresentationRequest| false))
            (session_display, ($crate::SessionDisplayRequest), $crate::SessionDisplay, (|_: &$crate::SessionDisplayRequest| false))
            (session_timeline, ($crate::SessionTimelineRequest), $crate::SessionTimeline, (|_: &$crate::SessionTimelineRequest| false))
            (import_handoff, ($crate::HandoffBatch), $crate::HandoffReceipt, (|_: &$crate::HandoffBatch| false))
            (list_session_displays, ($crate::SessionDisplayQuery), $crate::SessionDisplayPage, (|_: &$crate::SessionDisplayQuery| false))
            (list_project_details, ($crate::ProjectListQuery), $crate::ProjectDetailsList, (|_: &$crate::ProjectListQuery| false))
            (list_agent_catalog, ($crate::CatalogQuery), $crate::CatalogPage, (|_: &$crate::CatalogQuery| false))
            (command_replay, ($crate::CommandReplayRequest), $crate::CommandReplay, (|_: &$crate::CommandReplayRequest| false))
            (read_profile, ($crate::WorkerProfileRequest), $crate::WorkerProfileResponse, (|_: &$crate::WorkerProfileRequest| false))
            (retain_profile, ($crate::WorkerProfileRetentionRequest), $crate::WorkerProfileRetentionResponse, (|_: &$crate::WorkerProfileRetentionRequest| false))
            // Config
            (get_config, (talos_types::ConfigGetRequest), talos_types::ConfigResponse, (|_: &talos_types::ConfigGetRequest| false))
            (update_config, (talos_types::ConfigUpdateRequest), talos_types::ConfigResponse, (|params: &talos_types::ConfigUpdateRequest| params.value.requires_runtime_reload()))
            (delete_config, (talos_types::ConfigDeleteRequest), talos_types::ConfigDeleteResponse, (|_: &talos_types::ConfigDeleteRequest| true))
            (reload_config, (talos_types::ConfigReloadRequest), talos_types::ConfigReloadResponse, (|_: &talos_types::ConfigReloadRequest| true))
            // Desktop
            (desktop_open, (talos_types::WorkerDesktopOpen), (), (|_: &talos_types::WorkerDesktopOpen| false))
            // Memory
            (list_memory_files, (talos_types::MemoryFileListRequest), talos_types::MemoryFileListResponse, (|_: &talos_types::MemoryFileListRequest| false))
            (read_memory_file, (talos_types::MemoryFileReadRequest), talos_types::MemoryFileReadResponse, (|_: &talos_types::MemoryFileReadRequest| false))
            (write_memory_file, (talos_types::MemoryFileWriteRequest), talos_types::MemoryFileWriteResponse, (|_: &talos_types::MemoryFileWriteRequest| false))
            (search_memory, (talos_types::MemorySearchRequest), talos_types::MemorySearchResponse, (|_: &talos_types::MemorySearchRequest| false))
            (get_memory, (talos_types::MemoryGetRequest), talos_types::MemoryGetResponse, (|_: &talos_types::MemoryGetRequest| false))
            // ManagedFiles
            (list_files, ($crate::managed_files::ManagedFileQuery), talos_types::FileListResponse, (|_: &$crate::managed_files::ManagedFileQuery| false))
            (read_file, (talos_types::FileReadRequest), talos_types::FileInfo, (|_: &talos_types::FileReadRequest| false))
            (update_file, (talos_types::FileUpdateRequest), talos_types::FileInfo, (|_: &talos_types::FileUpdateRequest| false))
            (delete_file, (talos_types::FileDeleteRequest), talos_types::FileDeleteResponse, (|_: &talos_types::FileDeleteRequest| false))
            (read_file_range, ($crate::managed_files::ManagedFileRange), $crate::managed_files::ManagedFileBytes, (|_: &$crate::managed_files::ManagedFileRange| false))
            (begin_file_upload, (talos_types::FileUploadRequest), $crate::managed_files::ManagedFileTicket, (|_: &talos_types::FileUploadRequest| false))
            (write_file_chunk, ($crate::managed_files::ManagedFileChunk), (), (|_: &$crate::managed_files::ManagedFileChunk| false))
            (finish_file_upload, ($crate::managed_files::ManagedFileFinish), $crate::managed_files::ManagedFileFinished, (|_: &$crate::managed_files::ManagedFileFinish| false))
        }
    };
}

macro_rules! submit_signatures {
    ($(($method:ident, ($($params:ty)?), $result:ty, ($reserve:expr)))*) => {
        $(
            fn $method(
                &self,
                context: WorkerEnvironmentContext,
                $(params: $params,)?
            ) -> AgentFuture<'_, AgentResult<$result>>;
        )*
    };
}

pub type WorktreeUpdateStream =
    futures_util::stream::BoxStream<'static, AgentResult<talos_types::WorktreeUpdate>>;

/// Project only plain user text for pre-admission placement. Bound the whole
/// payload independently of how the Worker uses individual blocks.
pub fn placement_text_blocks(message: &talos_agent_api::AgentMessage) -> Vec<String> {
    use talos_agent_api::{AgentMessageBlockContent, AgentUserContent};

    const MAX_TEXT_BYTES: usize = 2048;
    let mut remaining = MAX_TEXT_BYTES;
    let mut blocks = Vec::new();
    for block in &message.blocks {
        let AgentMessageBlockContent::UserContent(AgentUserContent::Text { text }) = &block.content
        else {
            continue;
        };
        if text.is_empty() {
            continue;
        }
        let end = text.floor_char_boundary(remaining);
        blocks.push(text[..end].to_owned());
        remaining -= end;
        if remaining == 0 || end < text.len() {
            break;
        }
    }
    blocks
}

/// Trusted actor and optional saved Workspace binding; never a fabricated Session.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WorkerEnvironmentContext {
    pub user_id: String,
    pub username: Option<String>,
    pub workspace_id: Option<String>,
}

pub fn valid_environment_context(context: &WorkerEnvironmentContext) -> bool {
    !context.user_id.trim().is_empty()
        && context
            .workspace_id
            .as_ref()
            .is_none_or(|id| !id.trim().is_empty())
}

/// Node-local environment owner. Clients hide local/direct/outbound transport.
/// Callers authorize the selected node; network adapters additionally verify its lease
/// and actor. Implementations own path validation and I/O, never product persistence.
pub trait WorkerEnvironment: Send + Sync {
    /// Host-only candidates for local registration retirement. Never exposed over RPC.
    fn local_active_session_ids(&self) -> AgentFuture<'_, AgentResult<Vec<String>>> {
        Box::pin(async { Err(talos_error::TalosError::authorization_denied()) })
    }

    /// Read canonical Worker facts using an authorized saved Session identity.
    /// These reads remain available after the executable Agent definition is removed.
    fn read_session_events(
        &self,
        _params: crate::AgentSessionEventsParams,
    ) -> AgentFuture<'_, AgentResult<crate::AgentSessionEventsResult>> {
        Box::pin(async {
            Err(talos_error::TalosError::new(
                talos_error::ErrorCode::ServiceUnavailable,
                "Worker execution history is unavailable.",
            ))
        })
    }
    fn read_execution_payload(
        &self,
        _params: crate::AgentExecutionPayloadParams,
    ) -> AgentFuture<'_, AgentResult<crate::AgentExecutionPayloadResult>> {
        Box::pin(async {
            Err(talos_error::TalosError::new(
                talos_error::ErrorCode::ServiceUnavailable,
                "Worker execution payloads are unavailable.",
            ))
        })
    }
    fn read_session_execution_state(
        &self,
        _session: crate::AgentSessionContext,
    ) -> AgentFuture<'_, AgentResult<Option<crate::SessionExecutionState>>> {
        Box::pin(async {
            Err(talos_error::TalosError::new(
                talos_error::ErrorCode::ServiceUnavailable,
                "Worker execution state is unavailable.",
            ))
        })
    }

    // Inventory reads observe earlier definition writes on the same Connect stream,
    // including writes whose replies were lost.
    for_each_submit_rpc!(submit_signatures);

    /// Direct Managers consume the caller's stream. Network adapters use bounded chunks.
    fn upload_file_stream(
        &self,
        context: WorkerEnvironmentContext,
        request: talos_types::FileUploadRequest,
        body: crate::managed_files::FileByteStream,
    ) -> AgentFuture<'_, AgentResult<talos_types::FileUploadResponse>> {
        Box::pin(crate::managed_files::upload(self, context, request, body))
    }

    fn read_file_content(
        &self,
        context: WorkerEnvironmentContext,
        request: talos_types::FileReadRequest,
        max_bytes: u64,
    ) -> AgentFuture<'_, AgentResult<crate::managed_files::FileContent>> {
        Box::pin(async move {
            crate::managed_files::read_content(self, context, &request.file_id, max_bytes).await
        })
    }

    fn worktree(
        &self,
        context: WorkerEnvironmentContext,
        request: talos_types::WorktreeRequest,
    ) -> AgentFuture<'_, AgentResult<WorktreeUpdateStream>> {
        let _ = (context, request);
        Box::pin(async {
            Err(talos_error::TalosError::new(
                talos_error::ErrorCode::ServiceUnavailable,
                "Worker worktree operations are unavailable.",
            ))
        })
    }
}
