use super::*;
use crate::ServiceGateway;
use talos_agent_api::{
    AgentNativeSessionResult, AgentSessionActivityEvent, CancelSessionActivityRequest,
    NativeSessionRequest, RespondSessionActivityRequest, SessionActivityRequest,
};
use talos_types::*;

// Keep carrier delegation identical; Service remains the behavior owner.
macro_rules! delegate_gateway {
    (
        delegates { $( $name:ident($( $arg:ident: $arg_type:ty ),* $(,)?) -> $response:ty; )* }
        overrides { $( $override:item )* }
    ) => {
        #[async_trait]
        impl Gateway for ServiceGateway {
            $(
                async fn $name(&self, $( $arg: $arg_type ),*) -> $response {
                    ServiceGateway::$name(self, $( $arg ),*).await
                }
            )*
            $( $override )*
        }
    };
}

delegate_gateway! {
    delegates {
        create_session(actor: &Actor, source: talos_types::talos::SessionSource, request: talos_agent_api::SessionCreateRequest) -> TalosResult<SessionInfo>;
        manage_native_session(actor: &Actor, request: NativeSessionRequest) -> TalosResult<AgentNativeSessionResult>;
        respond_session_activity(actor: &Actor, request: RespondSessionActivityRequest) -> TalosResult<()>;
        read_session_activity(actor: &Actor, request: SessionActivityRequest) -> TalosResult<Option<AgentSessionActivityEvent>>;
        cancel_session_activity(actor: &Actor, request: CancelSessionActivityRequest) -> TalosResult<()>;
        session_automation(actor: &Actor, request: SessionAutomationReadRequest) -> TalosResult<SessionAutomationSnapshot>;
        execute_automation(actor: &Actor, request: AutomationRequest) -> TalosResult<AutomationControlResult>;
        list_automation(actor: &Actor, request: AutomationListRequest) -> TalosResult<AutomationListResponse>;
        automation_command_catalog(actor: &Actor, request: AutomationCommandCatalogRequest) -> TalosResult<AutomationCommandCatalogResponse>;
        resolve_automation_command(actor: &Actor, request: AutomationCommandResolveRequest) -> TalosResult<AutomationCommandResolveResponse>;
        list_builtin_jobs(actor: &Actor, request: BuiltinJobListRequest) -> TalosResult<BuiltinJobListResponse>;
        control_builtin_job(actor: &Actor, request: BuiltinJobControlRequest) -> TalosResult<BuiltinJobInfo>;
        list_computers(actor: &Actor, request: ComputerListRequest) -> TalosResult<ComputerListResponse>;
        read_computer(actor: &Actor, request: GetNodeRequest) -> TalosResult<NodeInfo>;
        create_computer(actor: &Actor, request: CreateNodeRequest) -> TalosResult<CreatedNode>;
        rename_computer(actor: &Actor, request: RenameComputerRequest) -> TalosResult<NodeInfo>;
        delete_computer(actor: &Actor, request: DeleteComputerRequest) -> TalosResult<DeleteComputerResponse>;
        set_computer_status(actor: &Actor, request: SetComputerStatusRequest) -> TalosResult<NodeInfo>;
        rotate_computer_credential(actor: &Actor, request: RotateCredentialRequest) -> TalosResult<NodeCredential>;
        read_managed_worker(actor: &Actor) -> TalosResult<ManagedWorkerResponse>;
        create_managed_worker(actor: &Actor) -> TalosResult<ManagedWorkerResponse>;
        start_managed_worker(actor: &Actor, request: ManagedWorkerActionRequest) -> TalosResult<ManagedWorkerResponse>;
        stop_managed_worker(actor: &Actor, request: ManagedWorkerActionRequest) -> TalosResult<ManagedWorkerResponse>;
        reset_managed_worker(actor: &Actor, request: ManagedWorkerActionRequest) -> TalosResult<ManagedWorkerResponse>;
        delete_managed_worker(actor: &Actor, request: DeleteManagedWorkerRequest) -> TalosResult<ManagedWorkerResponse>;
        read_profile(actor: &Actor, request: ProfileReadRequest) -> TalosResult<ProfileReadResponse>;
        start_turn(actor: &Actor, source: talos_types::talos::SessionSource, request: StartTurnRequest, idempotency_key: Option<String>) -> TalosResult<StartTurnResponse>;
        retry_turn(actor: &Actor, request: RetryTurnRequest) -> TalosResult<StartTurnResponse>;
        interrupt_turn(actor: &Actor, request: InterruptTurnRequest) -> TalosResult<InterruptTurnResponse>;
        add_queued_message(actor: &Actor, request: MessageQueueAddRequest) -> TalosResult<MessageQueue>;
        list_message_queue(actor: &Actor, request: MessageQueueListRequest) -> TalosResult<MessageQueue>;
        update_queued_message(actor: &Actor, request: MessageQueueUpdateRequest) -> TalosResult<MessageQueue>;
        delete_queued_message(actor: &Actor, request: MessageQueueDeleteRequest) -> TalosResult<MessageQueue>;
        reorder_message_queue(actor: &Actor, request: MessageQueueReorderRequest) -> TalosResult<MessageQueue>;
        start_queued_message(actor: &Actor, request: MessageQueueStartRequest) -> TalosResult<StartTurnResponse>;
        submit_turn_input(actor: &Actor, request: SubmitTurnInputRequest) -> TalosResult<SubmitTurnInputResponse>;
        subscribe_timeline(actor: &Actor, request: SubscribeTimelineRequest) -> TalosResult<SubscribeTimelineResponse>;
        recover_timeline(actor: &Actor, request: RecoverTimelineRequest) -> TalosResult<RecoverTimelineResponse>;
        list_sessions(actor: &Actor, request: SessionListRequest) -> TalosResult<SessionListResponse>;
        get_session(actor: &Actor, request: SessionGetRequest) -> TalosResult<SessionGetResponse>;
        get_session_history(actor: &Actor, request: SessionHistoryRequest) -> TalosResult<SessionHistoryResponse>;
        get_active_turn(actor: &Actor, request: SessionActiveTurnRequest) -> TalosResult<SessionActiveTurnResponse>;
        patch_session(actor: &Actor, request: SessionPatchRequest) -> TalosResult<SessionUpdateResponse>;
        close_session(actor: &Actor, request: SessionCloseRequest) -> TalosResult<SessionCloseResponse>;
        delete_session(actor: &Actor, request: SessionDeleteRequest) -> TalosResult<SessionDeleteResponse>;
        compact_session(actor: &Actor, request: SessionCompactRequest) -> TalosResult<SessionCompactResponse>;
        clear_session(actor: &Actor, request: SessionClearRequest) -> TalosResult<SessionClearResponse>;
        rebuild_session_view(actor: &Actor, request: SessionRebuildViewRequest) -> TalosResult<SessionRebuildViewResponse>;
        list_projects(actor: &Actor, request: ProjectListRequest) -> TalosResult<ProjectListResponse>;
        get_project(actor: &Actor, request: ProjectReadRequest) -> TalosResult<ProjectReadResponse>;
        create_project(actor: &Actor, request: ProjectCreateRequest) -> TalosResult<ProjectCreateResponse>;
        patch_project(actor: &Actor, request: ProjectPatchRequest) -> TalosResult<ProjectPatchResponse>;
        delete_project(actor: &Actor, request: ProjectDeleteRequest) -> TalosResult<ProjectDeleteResponse>;
        read_fs_directory(actor: &Actor, request: FsDirectoryReadRequest) -> TalosResult<FsDirectoryReadResponse>;
        create_fs_directory(actor: &Actor, request: FsDirectoryCreateRequest) -> TalosResult<FsDirectoryCreateResponse>;
        list_models(actor: &Actor, request: ModelListRequest) -> TalosResult<ModelListResponse>;
        get_config(actor: &Actor, request: ConfigGetRequest) -> TalosResult<ConfigResponse>;
        update_config(actor: &Actor, request: ConfigUpdateRequest) -> TalosResult<ConfigResponse>;
        delete_config(actor: &Actor, request: ConfigDeleteRequest) -> TalosResult<ConfigDeleteResponse>;
        reload_config(actor: &Actor, request: ConfigReloadRequest) -> TalosResult<ConfigReloadResponse>;
        list_skills(actor: &Actor, request: SkillsListRequest) -> TalosResult<SkillsListResponse>;
        refresh_skills(actor: &Actor, request: SkillsRefreshRequest) -> TalosResult<SkillsListResponse>;
        suggest_skills(actor: &Actor, request: SkillsSuggestRequest) -> TalosResult<SkillsSuggestResponse>;
        read_skill(actor: &Actor, request: SkillsReadRequest) -> TalosResult<SkillsReadResponse>;
        resolve_skills(actor: &Actor, request: SkillsResolveRequest) -> TalosResult<SkillsResolveResponse>;
        list_plugin_sources(actor: &Actor, request: PluginSourceListRequest) -> TalosResult<PluginSourceListResponse>;
        add_plugin_source(actor: &Actor, request: PluginSourceAddRequest) -> TalosResult<PluginSourceAddResponse>;
        refresh_plugin_source(actor: &Actor, request: PluginSourceRefreshRequest) -> TalosResult<PluginSourceRefreshResponse>;
        remove_plugin_source(actor: &Actor, request: PluginSourceRemoveRequest) -> TalosResult<PluginSourceRemoveResponse>;
        search_plugins(actor: &Actor, request: PluginSearchRequest) -> TalosResult<PluginSearchResponse>;
        list_plugins(actor: &Actor, request: PluginListRequest) -> TalosResult<PluginListResponse>;
        read_plugin(actor: &Actor, request: PluginReadRequest) -> TalosResult<PluginReadResponse>;
        install_plugin(actor: &Actor, request: PluginInstallRequest) -> TalosResult<PluginInstallResponse>;
        update_plugin(actor: &Actor, request: PluginUpdateRequest) -> TalosResult<PluginUpdateResponse>;
        uninstall_plugin(actor: &Actor, request: PluginUninstallRequest) -> TalosResult<PluginUninstallResponse>;
        enable_plugin(actor: &Actor, request: PluginEnableRequest) -> TalosResult<PluginEnableResponse>;
        disable_plugin(actor: &Actor, request: PluginDisableRequest) -> TalosResult<PluginDisableResponse>;
        upload_file(actor: &Actor, request: FileUploadRequest, body: FileByteStream) -> TalosResult<FileUploadResponse>;
        list_files(actor: &Actor, request: FileListRequest) -> TalosResult<FileListResponse>;
        read_file(actor: &Actor, request: FileReadRequest) -> TalosResult<FileReadResponse>;
        read_file_content(actor: &Actor, request: FileReadRequest) -> TalosResult<FileContentResponse>;
        read_file_preview(actor: &Actor, request: FilePreviewReadRequest) -> TalosResult<FilePreviewContent>;
        update_file(actor: &Actor, request: FileUpdateRequest) -> TalosResult<FileUpdateResponse>;
        delete_file(actor: &Actor, request: FileDeleteRequest) -> TalosResult<FileDeleteResponse>;
        list_memory_files(actor: &Actor, request: MemoryFileListRequest) -> TalosResult<MemoryFileListResponse>;
        read_memory_file(actor: &Actor, request: MemoryFileReadRequest) -> TalosResult<MemoryFileReadResponse>;
        write_memory_file(actor: &Actor, request: MemoryFileWriteRequest) -> TalosResult<MemoryFileWriteResponse>;
        search_memory(actor: &Actor, request: MemorySearchRequest) -> TalosResult<MemorySearchResponse>;
        get_memory(actor: &Actor, request: MemoryGetRequest) -> TalosResult<MemoryGetResponse>;
        workspace_info(actor: &Actor, request: WorkspaceInfoRequest) -> TalosResult<WorkspaceInfoResponse>;
        list_workspace_docs(actor: &Actor, request: WorkspaceDocListRequest) -> TalosResult<WorkspaceDocListResponse>;
        read_workspace_doc(actor: &Actor, request: WorkspaceDocReadRequest) -> TalosResult<WorkspaceDocReadResponse>;
        write_workspace_doc(actor: &Actor, request: WorkspaceDocWriteRequest) -> TalosResult<WorkspaceDocWriteResponse>;
        logout(actor: &Actor, request: AuthLogoutRequest) -> TalosResult<AuthLogoutResponse>;
        start_cloud_login(actor: &Actor, request: CloudLoginStartRequest, persistence: CloudLoginPersistence) -> TalosResult<CloudLoginStartResponse>;
        cloud_login_status(actor: &Actor, request: CloudLoginStatusRequest) -> TalosResult<CloudLoginStatusResponse>;
        cancel_cloud_login(actor: &Actor, request: CloudLoginCancelRequest) -> TalosResult<CloudLoginCancelResponse>;
        read_auth_session(actor: &Actor, request: AuthSessionReadRequest) -> TalosResult<AuthSessionReadResponse>;
        clear_auth_session(actor: &Actor, request: AuthSessionClearRequest) -> TalosResult<AuthSessionClearResponse>;
        current_user(actor: &Actor, request: UserCurrentRequest) -> TalosResult<UserCurrentResponse>;
        start() -> TalosResult<()>;
    }
    overrides {
        async fn read_git_checkout(
            &self,
            actor: &Actor,
            request: GitCheckoutRequest,
        ) -> TalosResult<GitCheckoutResponse> {
            self.service.read_git_checkout(actor, request).await
        }
        async fn trajectory_capabilities(
            &self,
            actor: &Actor,
        ) -> TalosResult<talos_agent_api::trajectory::TrajectoryCapabilitiesResponse> {
            self.service.trajectory_capabilities(actor).await
        }

        async fn read_turn_trajectory(
            &self,
            actor: &Actor,
            request: talos_agent_api::trajectory::TrajectoryReadTurnRequest,
        ) -> TalosResult<talos_agent_api::trajectory::TrajectoryReadTurnResponse> {
            self.service.read_turn_trajectory(actor, request).await
        }

        async fn read_request_trajectory(
            &self,
            actor: &Actor,
            request: talos_agent_api::trajectory::TrajectoryReadModelRequestRequest,
        ) -> TalosResult<talos_agent_api::trajectory::TrajectoryReadModelRequestResponse> {
            self.service.read_request_trajectory(actor, request).await
        }

        async fn read_tool_trajectory(
            &self,
            actor: &Actor,
            request: talos_agent_api::trajectory::TrajectoryReadToolRequest,
        ) -> TalosResult<talos_agent_api::trajectory::TrajectoryReadToolResponse> {
            self.service.read_tool_trajectory(actor, request).await
        }

        async fn read_trajectory_payload(
            &self,
            actor: &Actor,
            request: talos_agent_api::trajectory::TrajectoryReadPayloadRequest,
        ) -> TalosResult<talos_agent_api::trajectory::TrajectoryReadPayloadResponse> {
            self.service.read_trajectory_payload(actor, request).await
        }

        async fn import_mcp_server(
            &self,
            actor: &Actor,
            request: McpServerImportRequest,
        ) -> TalosResult<PluginInstallResponse> {
            self.service.import_mcp_server(actor, request).await
        }

        async fn start_mcp_authentication(
            &self,
            actor: &Actor,
            request: McpAuthenticationStartRequest,
        ) -> TalosResult<McpAuthenticationStartResponse> {
            self.service.start_mcp_authentication(actor, request).await
        }

        async fn start_mcp_authentication_with_origin(
            &self,
            actor: &Actor,
            request: McpAuthenticationStartRequest,
            callback_origin: Option<&str>,
        ) -> TalosResult<McpAuthenticationStartResponse> {
            self.service
                .start_mcp_authentication_with_origin(actor, request, callback_origin)
                .await
        }

        async fn read_mcp_authentication(
            &self,
            actor: &Actor,
            request: McpAuthenticationReadRequest,
        ) -> TalosResult<McpAuthenticationResponse> {
            self.service.read_mcp_authentication(actor, request).await
        }

        async fn update_mcp_credentials(
            &self,
            actor: &Actor,
            request: McpCredentialsUpdateRequest,
        ) -> TalosResult<McpAuthenticationResponse> {
            self.service.update_mcp_credentials(actor, request).await
        }

        async fn open_desktop(
            &self,
            actor: &Actor,
            request: DesktopOpenRequest,
        ) -> TalosResult<DesktopViewGrant> {
            self.service.open_desktop(actor, request).await
        }

        async fn browser(
            &self,
            actor: &Actor,
            request: BrowserRequest,
        ) -> TalosResult<BrowserSnapshot> {
            self.service.browser(actor, request).await
        }

        async fn list_mcp_servers(
            &self,
            actor: &Actor,
            request: McpServerListRequest,
        ) -> TalosResult<McpServerListResponse> {
            self.service.list_mcp_servers(actor, request).await
        }

        async fn prepare_file_preview(
            &self,
            actor: &Actor,
            request: FilePreviewPrepareRequest,
        ) -> TalosResult<FilePreviewDescriptor> {
            self.service.prepare_file_preview(actor, request).await
        }

        async fn read_file_preview_capability(
            &self,
            request: FilePreviewReadRequest,
        ) -> TalosResult<FilePreviewBytes> {
            self.service.read_file_preview_capability(request).await
        }

        async fn close_file_preview(
            &self,
            actor: &Actor,
            request: FilePreviewCloseRequest,
        ) -> TalosResult<FilePreviewCloseResponse> {
            self.service.close_file_preview(actor, request).await
        }
    }
}
