//! Existing product API delegation for this client transport.
use super::*;

#[async_trait]
impl GatewayClient for AppServerClient {
    async fn create_session(
        &mut self,
        request: talos_agent_api::SessionCreateRequest,
    ) -> TalosResult<talos_types::SessionInfo> {
        self.request_typed("session/create", request).await
    }

    async fn manage_native_session(
        &mut self,
        request: talos_agent_api::NativeSessionRequest,
    ) -> TalosResult<talos_agent_api::AgentNativeSessionResult> {
        self.request_typed("session/manageNative", request).await
    }

    async fn respond_session_activity(
        &mut self,
        request: talos_agent_api::RespondSessionActivityRequest,
    ) -> TalosResult<()> {
        self.request_typed("session/respondActivity", request).await
    }

    async fn read_session_activity(
        &mut self,
        request: talos_agent_api::SessionActivityRequest,
    ) -> TalosResult<Option<talos_agent_api::AgentSessionActivityEvent>> {
        self.request_typed("session/activity", request).await
    }

    async fn cancel_session_activity(
        &mut self,
        request: talos_agent_api::CancelSessionActivityRequest,
    ) -> TalosResult<()> {
        self.request_typed("session/cancelActivity", request).await
    }

    async fn session_automation(
        &mut self,
        request: talos_types::SessionAutomationReadRequest,
    ) -> TalosResult<talos_types::SessionAutomationSnapshot> {
        self.request_typed("automation/read", request).await
    }
    async fn execute_automation(
        &mut self,
        request: talos_types::AutomationRequest,
    ) -> TalosResult<talos_types::AutomationControlResult> {
        self.request_typed("automation/execute", request).await
    }
    async fn list_automation(
        &mut self,
        request: talos_types::AutomationListRequest,
    ) -> TalosResult<talos_types::AutomationListResponse> {
        self.request_typed("automation/list", request).await
    }
    async fn automation_command_catalog(
        &mut self,
        request: talos_types::AutomationCommandCatalogRequest,
    ) -> TalosResult<talos_types::AutomationCommandCatalogResponse> {
        self.request_typed("automation/commandCatalog", request)
            .await
    }
    async fn resolve_automation_command(
        &mut self,
        request: talos_types::AutomationCommandResolveRequest,
    ) -> TalosResult<talos_types::AutomationCommandResolveResponse> {
        self.request_typed("automation/resolveCommand", request)
            .await
    }
    async fn list_builtin_jobs(
        &mut self,
        request: talos_types::BuiltinJobListRequest,
    ) -> TalosResult<talos_types::BuiltinJobListResponse> {
        self.request_typed("builtinJob/list", request).await
    }
    async fn control_builtin_job(
        &mut self,
        request: talos_types::BuiltinJobControlRequest,
    ) -> TalosResult<talos_types::BuiltinJobInfo> {
        self.request_typed("builtinJob/control", request).await
    }

    async fn local_computer(&mut self) -> TalosResult<talos_types::LocalComputerResponse> {
        self.request_typed("computer/local", Option::<()>::None)
            .await
    }

    async fn list_computers(
        &mut self,
        request: talos_types::ComputerListRequest,
    ) -> TalosResult<talos_types::ComputerListResponse> {
        self.request_typed("computer/list", request).await
    }

    async fn read_computer(
        &mut self,
        request: talos_types::GetNodeRequest,
    ) -> TalosResult<talos_types::NodeInfo> {
        self.request_typed("computer/read", request).await
    }

    async fn create_computer(
        &mut self,
        request: talos_types::CreateNodeRequest,
    ) -> TalosResult<talos_types::CreatedNode> {
        self.request_typed("computer/create", request).await
    }

    async fn rename_computer(
        &mut self,
        request: talos_types::RenameComputerRequest,
    ) -> TalosResult<talos_types::NodeInfo> {
        self.request_typed("computer/rename", request).await
    }

    async fn delete_computer(
        &mut self,
        request: talos_types::DeleteComputerRequest,
    ) -> TalosResult<talos_types::DeleteComputerResponse> {
        self.request_typed("computer/delete", request).await
    }

    async fn set_computer_status(
        &mut self,
        request: talos_types::SetComputerStatusRequest,
    ) -> TalosResult<talos_types::NodeInfo> {
        self.request_typed("computer/setStatus", request).await
    }

    async fn rotate_computer_credential(
        &mut self,
        request: talos_types::RotateCredentialRequest,
    ) -> TalosResult<talos_types::NodeCredential> {
        self.request_typed("computer/rotateCredential", request)
            .await
    }

    async fn read_managed_worker(&mut self) -> TalosResult<talos_types::ManagedWorkerResponse> {
        self.request_typed("computer/readManagedWorker", Option::<()>::None)
            .await
    }

    async fn create_managed_worker(&mut self) -> TalosResult<talos_types::ManagedWorkerResponse> {
        self.request_typed("computer/createManagedWorker", Option::<()>::None)
            .await
    }

    async fn start_managed_worker(
        &mut self,
        request: talos_types::ManagedWorkerActionRequest,
    ) -> TalosResult<talos_types::ManagedWorkerResponse> {
        self.request_typed("computer/startManagedWorker", request)
            .await
    }

    async fn stop_managed_worker(
        &mut self,
        request: talos_types::ManagedWorkerActionRequest,
    ) -> TalosResult<talos_types::ManagedWorkerResponse> {
        self.request_typed("computer/stopManagedWorker", request)
            .await
    }

    async fn reset_managed_worker(
        &mut self,
        request: talos_types::ManagedWorkerActionRequest,
    ) -> TalosResult<talos_types::ManagedWorkerResponse> {
        self.request_typed("computer/resetManagedWorker", request)
            .await
    }

    async fn delete_managed_worker(
        &mut self,
        request: talos_types::DeleteManagedWorkerRequest,
    ) -> TalosResult<talos_types::ManagedWorkerResponse> {
        self.request_typed("computer/deleteManagedWorker", request)
            .await
    }

    async fn read_auth_session(
        &mut self,
        request: AuthSessionReadRequest,
    ) -> TalosResult<AuthSessionReadResponse> {
        self.request_typed("auth/session/read", request).await
    }

    async fn clear_auth_session(
        &mut self,
        request: AuthSessionClearRequest,
    ) -> TalosResult<AuthSessionClearResponse> {
        let response = self.request_typed("auth/session/clear", request).await?;
        self.actor_credentials = None;
        Ok(response)
    }

    async fn auth_logout(&mut self, request: AuthLogoutRequest) -> TalosResult<AuthLogoutResponse> {
        let response = self.request_typed("auth/logout", request).await?;
        self.actor_credentials = None;
        Ok(response)
    }

    async fn start_cloud_login(
        &mut self,
        request: CloudLoginStartRequest,
    ) -> TalosResult<CloudLoginStartResponse> {
        self.request_typed("auth/login/start", request).await
    }

    async fn cloud_login_status(
        &mut self,
        request: CloudLoginStatusRequest,
    ) -> TalosResult<CloudLoginStatusResponse> {
        let response: CloudLoginStatusResponse =
            self.request_typed("auth/login/status", request).await?;
        if let CloudLoginStatusResponse::Authenticated { access_token, .. } = &response {
            self.actor_credentials = Some(existing_session_credentials(access_token.clone()));
        }
        Ok(response)
    }

    async fn cancel_cloud_login(
        &mut self,
        request: CloudLoginCancelRequest,
    ) -> TalosResult<CloudLoginCancelResponse> {
        self.request_typed("auth/login/cancel", request).await
    }

    async fn current_user(
        &mut self,
        request: UserCurrentRequest,
    ) -> TalosResult<UserCurrentResponse> {
        self.request_typed("user/current", request).await
    }

    async fn read_profile(
        &mut self,
        request: ProfileReadRequest,
    ) -> TalosResult<ProfileReadResponse> {
        self.request_typed("profile/read", request).await
    }

    async fn list_models(&mut self, request: ModelListRequest) -> TalosResult<ModelListResponse> {
        self.request_typed("model/list", request).await
    }

    async fn get_config(&mut self, request: ConfigGetRequest) -> TalosResult<ConfigResponse> {
        self.request_typed("config/get", request).await
    }

    async fn update_config(&mut self, request: ConfigUpdateRequest) -> TalosResult<ConfigResponse> {
        self.request_typed("config/update", request).await
    }

    async fn delete_config(
        &mut self,
        request: ConfigDeleteRequest,
    ) -> TalosResult<ConfigDeleteResponse> {
        self.request_typed("config/delete", request).await
    }

    async fn reload_config(
        &mut self,
        request: ConfigReloadRequest,
    ) -> TalosResult<ConfigReloadResponse> {
        self.request_typed("config/reload", request).await
    }

    async fn list_skills(&mut self, request: SkillsListRequest) -> TalosResult<SkillsListResponse> {
        self.request_typed("skills/list", request).await
    }

    async fn refresh_skills(
        &mut self,
        request: SkillsRefreshRequest,
    ) -> TalosResult<SkillsListResponse> {
        self.request_typed("skills/refresh", request).await
    }

    async fn suggest_skills(
        &mut self,
        request: SkillsSuggestRequest,
    ) -> TalosResult<SkillsSuggestResponse> {
        self.request_typed("skills/suggest", request).await
    }

    async fn read_skill(&mut self, request: SkillsReadRequest) -> TalosResult<SkillsReadResponse> {
        self.request_typed("skills/read", request).await
    }

    async fn resolve_skills(
        &mut self,
        request: SkillsResolveRequest,
    ) -> TalosResult<SkillsResolveResponse> {
        self.request_typed("skills/resolve", request).await
    }

    async fn list_sessions(
        &mut self,
        request: SessionListRequest,
    ) -> TalosResult<SessionListResponse> {
        self.request_typed("session/list", request).await
    }

    async fn get_session(&mut self, request: SessionGetRequest) -> TalosResult<SessionGetResponse> {
        self.request_typed("session/get", request).await
    }

    async fn trajectory_capabilities(
        &mut self,
    ) -> TalosResult<talos_agent_api::trajectory::TrajectoryCapabilitiesResponse> {
        match self
            .request_typed("trajectory/capabilities", None::<()>)
            .await
        {
            Err(error) if super::response::trajectory_method_absent(&error) => Ok(
                talos_agent_api::trajectory::TrajectoryCapabilitiesResponse { supported: false },
            ),
            result => result,
        }
    }
    async fn read_turn_trajectory(
        &mut self,
        request: talos_agent_api::trajectory::TrajectoryReadTurnRequest,
    ) -> TalosResult<talos_agent_api::trajectory::TrajectoryReadTurnResponse> {
        self.request_typed("trajectory/readTurn", request).await
    }
    async fn read_request_trajectory(
        &mut self,
        request: talos_agent_api::trajectory::TrajectoryReadModelRequestRequest,
    ) -> TalosResult<talos_agent_api::trajectory::TrajectoryReadModelRequestResponse> {
        self.request_typed("trajectory/readRequest", request).await
    }
    async fn read_tool_trajectory(
        &mut self,
        request: talos_agent_api::trajectory::TrajectoryReadToolRequest,
    ) -> TalosResult<talos_agent_api::trajectory::TrajectoryReadToolResponse> {
        self.request_typed("trajectory/readTool", request).await
    }
    async fn read_trajectory_payload(
        &mut self,
        request: talos_agent_api::trajectory::TrajectoryReadPayloadRequest,
    ) -> TalosResult<talos_agent_api::trajectory::TrajectoryReadPayloadResponse> {
        self.request_typed("trajectory/readPayload", request).await
    }
    async fn get_session_history(
        &mut self,
        request: SessionHistoryRequest,
    ) -> TalosResult<SessionHistoryResponse> {
        self.request_typed("session/history", request).await
    }

    async fn get_active_turn(
        &mut self,
        request: SessionActiveTurnRequest,
    ) -> TalosResult<SessionActiveTurnResponse> {
        self.request_typed("session/active_turn", request).await
    }

    async fn patch_session(
        &mut self,
        request: SessionPatchRequest,
    ) -> TalosResult<SessionUpdateResponse> {
        self.request_typed("session/patch", request).await
    }

    async fn close_session(
        &mut self,
        request: SessionCloseRequest,
    ) -> TalosResult<SessionCloseResponse> {
        self.request_typed("session/close", request).await
    }

    async fn delete_session(
        &mut self,
        request: SessionDeleteRequest,
    ) -> TalosResult<SessionDeleteResponse> {
        self.request_typed("session/delete", request).await
    }

    async fn compact_session(
        &mut self,
        request: SessionCompactRequest,
    ) -> TalosResult<SessionCompactResponse> {
        self.request_typed("session/compact", request).await
    }

    async fn clear_session(
        &mut self,
        request: SessionClearRequest,
    ) -> TalosResult<SessionClearResponse> {
        self.request_typed("session/clear", request).await
    }

    async fn rebuild_session_view(
        &mut self,
        request: SessionRebuildViewRequest,
    ) -> TalosResult<SessionRebuildViewResponse> {
        self.request_typed("session/rebuildView", request).await
    }

    async fn recover_timeline(
        &mut self,
        request: RecoverTimelineRequest,
    ) -> TalosResult<RecoverTimelineResponse> {
        self.request_typed("timeline/recover", request).await
    }

    async fn subscribe_timeline(
        &mut self,
        request: SubscribeTimelineRequest,
    ) -> TalosResult<SubscribeTimelineResponse> {
        self.request_typed("event/subscribe", request).await
    }

    async fn open_timeline_stream(
        &mut self,
        request: SubscribeTimelineRequest,
    ) -> TalosResult<TimelineStreamSubscription> {
        if self.product_http.is_some() {
            return self.open_product_timeline(request).await;
        }
        let session_id = request.session_id.clone();
        let response = self.subscribe_timeline(request).await?;
        let subscription_id = response.subscription_id.clone();
        let (tx, rx) = mpsc::channel(256);
        let (message_queue_tx, message_queue_rx) = mpsc::channel(256);
        let (automation_tx, automation_rx) = mpsc::channel(256);
        {
            let mut streams = self.subscription_senders.lock().await;
            let buffered_events = self
                .pending_subscription_events
                .lock()
                .await
                .remove(&subscription_id)
                .unwrap_or_default();
            for event in buffered_events {
                if event.event.identity().session_id == session_id && tx.try_send(event).is_err() {
                    break;
                }
            }
            streams.insert(
                subscription_id,
                SubscriptionStream {
                    session_id,
                    sender: tx,
                    message_queue_sender: message_queue_tx,
                    automation_sender: automation_tx,
                },
            );
        }
        Ok(TimelineStreamSubscription {
            response,
            stream: TimelineEventStream::new(rx),
            message_queue_changes: MessageQueueChangeStream::new(message_queue_rx),
            automation_changes: AutomationChangeStream::new(automation_rx),
        })
    }

    async fn unsubscribe_timeline(
        &mut self,
        request: EventUnsubscribeRequest,
    ) -> TalosResult<EventUnsubscribeResponse> {
        if let Some(http) = &self.product_http {
            let task = http
                .tasks
                .lock()
                .expect("Product subscription tasks lock")
                .remove(&request.subscription_id);
            let unsubscribed = if let Some(task) = task {
                task.abort();
                let _ = task.await;
                true
            } else {
                false
            };
            return Ok(EventUnsubscribeResponse {
                subscription_id: request.subscription_id,
                unsubscribed,
            });
        }
        self.subscription_senders
            .lock()
            .await
            .remove(&request.subscription_id);
        self.pending_subscription_events
            .lock()
            .await
            .remove(&request.subscription_id);
        self.request_typed("event/unsubscribe", request).await
    }

    async fn start_turn(&mut self, request: StartTurnRequest) -> TalosResult<StartTurnResponse> {
        self.request_typed("turn/start", request).await
    }

    async fn retry_turn(&mut self, request: RetryTurnRequest) -> TalosResult<StartTurnResponse> {
        self.request_typed("turn/retry", request).await
    }

    async fn interrupt_turn(
        &mut self,
        request: InterruptTurnRequest,
    ) -> TalosResult<InterruptTurnResponse> {
        self.request_typed("turn/interrupt", request).await
    }

    async fn add_queued_message(
        &mut self,
        request: MessageQueueAddRequest,
    ) -> TalosResult<MessageQueue> {
        self.request_typed("messageQueue/add", request).await
    }

    async fn list_message_queue(
        &mut self,
        request: MessageQueueListRequest,
    ) -> TalosResult<MessageQueue> {
        self.request_typed("messageQueue/list", request).await
    }

    async fn update_queued_message(
        &mut self,
        request: MessageQueueUpdateRequest,
    ) -> TalosResult<MessageQueue> {
        self.request_typed("messageQueue/update", request).await
    }

    async fn delete_queued_message(
        &mut self,
        request: MessageQueueDeleteRequest,
    ) -> TalosResult<MessageQueue> {
        self.request_typed("messageQueue/delete", request).await
    }

    async fn reorder_message_queue(
        &mut self,
        request: MessageQueueReorderRequest,
    ) -> TalosResult<MessageQueue> {
        self.request_typed("messageQueue/reorder", request).await
    }

    async fn start_queued_message(
        &mut self,
        request: MessageQueueStartRequest,
    ) -> TalosResult<StartTurnResponse> {
        self.request_typed("messageQueue/start", request).await
    }

    async fn submit_turn_input(
        &mut self,
        request: SubmitTurnInputRequest,
    ) -> TalosResult<SubmitTurnInputResponse> {
        self.request_typed("turn/input", request).await
    }

    async fn list_projects(
        &mut self,
        request: ProjectListRequest,
    ) -> TalosResult<ProjectListResponse> {
        self.request_typed("project/list", request).await
    }

    async fn get_project(
        &mut self,
        request: ProjectReadRequest,
    ) -> TalosResult<ProjectReadResponse> {
        self.request_typed("project/read", request).await
    }

    async fn create_project(
        &mut self,
        request: ProjectCreateRequest,
    ) -> TalosResult<ProjectCreateResponse> {
        self.request_typed("project/create", request).await
    }

    async fn patch_project(
        &mut self,
        request: ProjectPatchRequest,
    ) -> TalosResult<ProjectPatchResponse> {
        self.request_typed("project/patch", request).await
    }

    async fn delete_project(
        &mut self,
        request: ProjectDeleteRequest,
    ) -> TalosResult<ProjectDeleteResponse> {
        self.request_typed("project/delete", request).await
    }

    async fn read_fs_directory(
        &mut self,
        request: FsDirectoryReadRequest,
    ) -> TalosResult<FsDirectoryReadResponse> {
        self.request_typed("fs/directory/read", request).await
    }

    async fn create_fs_directory(
        &mut self,
        request: FsDirectoryCreateRequest,
    ) -> TalosResult<FsDirectoryCreateResponse> {
        self.request_typed("fs/directory/create", request).await
    }

    async fn list_plugin_sources(
        &mut self,
        request: PluginSourceListRequest,
    ) -> TalosResult<PluginSourceListResponse> {
        self.request_typed("plugin/source/list", request).await
    }

    async fn add_plugin_source(
        &mut self,
        request: PluginSourceAddRequest,
    ) -> TalosResult<PluginSourceAddResponse> {
        self.request_typed("plugin/source/add", request).await
    }

    async fn refresh_plugin_source(
        &mut self,
        request: PluginSourceRefreshRequest,
    ) -> TalosResult<PluginSourceRefreshResponse> {
        self.request_typed("plugin/source/refresh", request).await
    }

    async fn remove_plugin_source(
        &mut self,
        request: PluginSourceRemoveRequest,
    ) -> TalosResult<PluginSourceRemoveResponse> {
        self.request_typed("plugin/source/remove", request).await
    }

    async fn search_plugins(
        &mut self,
        request: PluginSearchRequest,
    ) -> TalosResult<PluginSearchResponse> {
        self.request_typed("plugin/search", request).await
    }

    async fn import_mcp_server(
        &mut self,
        request: talos_types::McpServerImportRequest,
    ) -> TalosResult<talos_types::PluginInstallResponse> {
        self.request_typed("mcp/server/import", request).await
    }

    async fn start_mcp_authentication(
        &mut self,
        request: talos_types::McpAuthenticationStartRequest,
    ) -> TalosResult<talos_types::McpAuthenticationStartResponse> {
        self.request_typed("mcp/server/auth/start", request).await
    }

    async fn read_mcp_authentication(
        &mut self,
        request: talos_types::McpAuthenticationReadRequest,
    ) -> TalosResult<talos_types::McpAuthenticationResponse> {
        self.request_typed("mcp/server/auth/read", request).await
    }

    async fn update_mcp_credentials(
        &mut self,
        request: talos_types::McpCredentialsUpdateRequest,
    ) -> TalosResult<talos_types::McpAuthenticationResponse> {
        self.request_typed("mcp/server/credentials/update", request)
            .await
    }

    async fn open_desktop(
        &mut self,
        request: talos_types::DesktopOpenRequest,
    ) -> TalosResult<talos_types::DesktopViewGrant> {
        self.request_typed("desktop/open", request).await
    }

    async fn browser(
        &mut self,
        request: talos_types::BrowserRequest,
    ) -> TalosResult<talos_types::BrowserSnapshot> {
        self.request_typed("browser/operate", request).await
    }

    async fn list_mcp_servers(
        &mut self,
        request: talos_types::McpServerListRequest,
    ) -> TalosResult<talos_types::McpServerListResponse> {
        self.request_typed("mcp/server/list", request).await
    }

    async fn list_plugins(
        &mut self,
        request: PluginListRequest,
    ) -> TalosResult<PluginListResponse> {
        self.request_typed("plugin/list", request).await
    }

    async fn read_plugin(&mut self, request: PluginReadRequest) -> TalosResult<PluginReadResponse> {
        self.request_typed("plugin/read", request).await
    }

    async fn install_plugin(
        &mut self,
        request: PluginInstallRequest,
    ) -> TalosResult<PluginInstallResponse> {
        self.request_typed("plugin/install", request).await
    }

    async fn update_plugin(
        &mut self,
        request: PluginUpdateRequest,
    ) -> TalosResult<PluginUpdateResponse> {
        self.request_typed("plugin/update", request).await
    }

    async fn uninstall_plugin(
        &mut self,
        request: PluginUninstallRequest,
    ) -> TalosResult<PluginUninstallResponse> {
        self.request_typed("plugin/uninstall", request).await
    }

    async fn enable_plugin(
        &mut self,
        request: PluginEnableRequest,
    ) -> TalosResult<PluginEnableResponse> {
        self.request_typed("plugin/enable", request).await
    }

    async fn disable_plugin(
        &mut self,
        request: PluginDisableRequest,
    ) -> TalosResult<PluginDisableResponse> {
        self.request_typed("plugin/disable", request).await
    }

    async fn upload_file(
        &mut self,
        request: talos_types::FileUploadRequest,
        data: bytes::Bytes,
    ) -> TalosResult<talos_types::FileUploadResponse> {
        self.request_typed("file/upload", files::file_upload_params(request, data))
            .await
    }

    async fn list_files(
        &mut self,
        request: talos_types::FileListRequest,
    ) -> TalosResult<talos_types::FileListResponse> {
        self.request_typed("file/list", request).await
    }

    async fn read_file(
        &mut self,
        request: talos_types::FileReadRequest,
    ) -> TalosResult<talos_types::FileReadResponse> {
        self.request_typed("file/read", request).await
    }

    async fn read_file_content(
        &mut self,
        request: talos_types::FileReadRequest,
    ) -> TalosResult<crate::FileDownloadResponse> {
        use base64::Engine;
        let response: talos_types::FileContentResponse =
            self.request_typed("file/content", request).await?;
        let data = base64::engine::general_purpose::STANDARD
            .decode(response.data_base64)
            .map_err(|error| {
                TalosError::internal_with_source(
                    "File content response contains invalid base64.",
                    error,
                )
            })?;
        Ok(crate::FileDownloadResponse {
            file: response.file,
            data: data.into(),
        })
    }

    async fn update_file(
        &mut self,
        request: talos_types::FileUpdateRequest,
    ) -> TalosResult<talos_types::FileUpdateResponse> {
        self.request_typed("file/update", request).await
    }

    async fn delete_file(
        &mut self,
        request: talos_types::FileDeleteRequest,
    ) -> TalosResult<talos_types::FileDeleteResponse> {
        self.request_typed("file/delete", request).await
    }

    async fn list_memory_files(
        &mut self,
        request: MemoryFileListRequest,
    ) -> TalosResult<MemoryFileListResponse> {
        self.request_typed("memory/file/list", request).await
    }

    async fn read_memory_file(
        &mut self,
        request: MemoryFileReadRequest,
    ) -> TalosResult<MemoryFileReadResponse> {
        self.request_typed("memory/file/read", request).await
    }

    async fn write_memory_file(
        &mut self,
        request: MemoryFileWriteRequest,
    ) -> TalosResult<MemoryFileWriteResponse> {
        self.request_typed("memory/file/write", request).await
    }

    async fn search_memory(
        &mut self,
        request: MemorySearchRequest,
    ) -> TalosResult<MemorySearchResponse> {
        self.request_typed("memory/search", request).await
    }

    async fn get_memory(&mut self, request: MemoryGetRequest) -> TalosResult<MemoryGetResponse> {
        self.request_typed("memory/get", request).await
    }

    async fn workspace_info(
        &mut self,
        request: WorkspaceInfoRequest,
    ) -> TalosResult<WorkspaceInfoResponse> {
        self.request_typed("workspace/info", request).await
    }

    async fn list_workspace_docs(
        &mut self,
        request: WorkspaceDocListRequest,
    ) -> TalosResult<WorkspaceDocListResponse> {
        self.request_typed("workspace/doc/list", request).await
    }

    async fn read_workspace_doc(
        &mut self,
        request: WorkspaceDocReadRequest,
    ) -> TalosResult<WorkspaceDocReadResponse> {
        self.request_typed("workspace/doc/read", request).await
    }

    async fn write_workspace_doc(
        &mut self,
        request: WorkspaceDocWriteRequest,
    ) -> TalosResult<WorkspaceDocWriteResponse> {
        self.request_typed("workspace/doc/write", request).await
    }

    async fn shutdown(&mut self) -> TalosResult<()> {
        self.shutdown().await
    }
}
