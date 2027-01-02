/// Single-source manifest of all northbound product API methods.
///
/// Row shape:
/// `(Variant, "wire/name", fn_ident, ReqTy, RespTy, [ts_attrs], param_def, transfer, target)`
#[macro_export]
macro_rules! gateway_api_manifest {
    ($cb:ident) => {
        $cb! {
            (AgentProviderList, "agentProvider/list", list_agent_providers, $crate::__reexports::talos_types::GetNodeRequest, $crate::__reexports::talos_types::AgentProviderListResponse, [], obj, normal, req_node_id);
            (AgentProviderAccountStatus, "agentProvider/accountStatus", agent_provider_account_status, $crate::__reexports::talos_types::AgentProviderAccountStatusRequest, $crate::__reexports::talos_types::AgentProviderAccountStatusResponse, [], obj, normal, req_node_id);
            (AgentTeamList, "agentTeam/list", list_agent_teams, $crate::__reexports::talos_types::AgentTeamListRequest, $crate::__reexports::talos_types::AgentTeamListResponse, [], obj, normal, opt_node_id);
            (AgentTeamCreate, "agentTeam/create", create_agent_team, $crate::__reexports::talos_types::AgentTeamCreateRequest, $crate::__reexports::talos_types::AgentTeam, [], obj, normal, opt_node_id);
            (AgentList, "agent/list", list_agents, $crate::__reexports::talos_types::AgentListRequest, $crate::__reexports::talos_types::AgentListResponse, [], obj, normal, opt_node_id);
            (AgentRead, "agent/read", read_agent, $crate::__reexports::talos_types::AgentReadRequest, $crate::__reexports::talos_types::AgentInfo, [], obj, normal, agent_ref_node_id);
            (AgentCreate, "agent/create", create_agent, $crate::__reexports::talos_types::AgentCreateRequest, $crate::__reexports::talos_types::AgentInfo, [], obj, normal, agent_ref_node_id);
            (AgentUpdate, "agent/update", update_agent, $crate::__reexports::talos_types::AgentUpdateRequest, $crate::__reexports::talos_types::AgentInfo, [], obj, normal, agent_ref_node_id);
            (AgentDelete, "agent/delete", delete_agent, $crate::__reexports::talos_types::AgentDeleteRequest, $crate::__reexports::talos_types::AgentDeleteResponse, [], obj, normal, agent_ref_node_id);
            (AgentLeaderHandoff, "agent/handoff", handoff_agent_leader, $crate::__reexports::talos_types::AgentLeaderHandoffRequest, $crate::__reexports::talos_types::AgentLeaderHandoffResponse, [], obj, normal, agent_ref_node_id);
            (AgentMerge, "agent/merge", merge_agent, $crate::__reexports::talos_types::AgentMergeRequest, $crate::__reexports::talos_types::AgentMergeResponse, [], obj, normal, agent_ref_node_id);
            (AgentMoveTeam, "agent/moveTeam", move_agent_team, $crate::__reexports::talos_types::AgentMoveTeamRequest, $crate::__reexports::talos_types::AgentMoveTeamResponse, [], obj, normal, agent_ref_node_id);
            (AgentSend, "agent/send", send_agent_message, $crate::__reexports::talos_types::AgentSendRequest, $crate::__reexports::talos_types::StartTurnResponse, [], obj, normal, agent_ref_node_id);
            (AutomationRead, "automation/read", session_automation, $crate::__reexports::talos_types::SessionAutomationReadRequest, $crate::__reexports::talos_types::SessionAutomationSnapshot, [], obj, normal, none);
            (AutomationExecute, "automation/execute", execute_automation, $crate::__reexports::talos_types::AutomationRequest, $crate::__reexports::talos_types::AutomationControlResult, [], obj, normal, none);
            (AutomationList, "automation/list", list_automation, $crate::__reexports::talos_types::AutomationListRequest, $crate::__reexports::talos_types::AutomationListResponse, [], obj, normal, none);
            (AutomationCommandCatalog, "automation/commandCatalog", automation_command_catalog, $crate::__reexports::talos_types::AutomationCommandCatalogRequest, $crate::__reexports::talos_types::AutomationCommandCatalogResponse, [], obj, normal, none);
            (AutomationResolveCommand, "automation/resolveCommand", resolve_automation_command, $crate::__reexports::talos_types::AutomationCommandResolveRequest, $crate::__reexports::talos_types::AutomationCommandResolveResponse, [], obj, normal, none);
            (BuiltinJobList, "builtinJob/list", list_builtin_jobs, $crate::__reexports::talos_types::BuiltinJobListRequest, $crate::__reexports::talos_types::BuiltinJobListResponse, [], obj, normal, req_computer_id);
            (BuiltinJobControl, "builtinJob/control", control_builtin_job, $crate::__reexports::talos_types::BuiltinJobControlRequest, $crate::__reexports::talos_types::BuiltinJobInfo, [], obj, normal, req_computer_id);
            (Initialize, "initialize", initialize, $crate::__reexports::InitializeParams, $crate::__reexports::InitializeResponse, [], obj, normal, none);
            (DesktopStreamOpen, "desktop/streamOpen", desktop_stream_open, $crate::__reexports::talos_types::DesktopStreamOpen, (), [], obj, normal, none);
            (DesktopStreamSend, "desktop/streamSend", desktop_stream_send, $crate::__reexports::talos_types::DesktopStreamSend, (), [], obj, normal, none);
            (DesktopStreamClose, "desktop/streamClose", desktop_stream_close, $crate::__reexports::talos_types::DesktopStreamClose, (), [], obj, normal, none);
            (DesktopComputerIdentity, "desktop/computerIdentity", desktop_computer_identity, Option<()>, $crate::__reexports::talos_types::DesktopComputerIdentityResponse, [#[ts(type = "null")]], null, normal, none);
            (DesktopComputerEnroll, "desktop/computerEnroll", desktop_computer_enroll, $crate::__reexports::talos_types::DesktopComputerEnrollParams, $crate::__reexports::talos_types::DesktopComputerIdentityResponse, [], obj, normal, none);
            (ComputerLocal, "computer/local", local_computer, Option<()>, $crate::__reexports::talos_types::LocalComputerResponse, [#[ts(type = "null")]], null, normal, none);
            (ComputerList, "computer/list", list_computers, $crate::__reexports::talos_types::ComputerListRequest, $crate::__reexports::talos_types::ComputerListResponse, [], obj, normal, none);
            (ComputerRead, "computer/read", read_computer, $crate::__reexports::talos_types::GetNodeRequest, $crate::__reexports::talos_types::NodeInfo, [], obj, normal, none);
            (ComputerCreate, "computer/create", create_computer, $crate::__reexports::talos_types::CreateNodeRequest, $crate::__reexports::talos_types::CreatedNode, [], obj, normal, none);
            (ComputerRename, "computer/rename", rename_computer, $crate::__reexports::talos_types::RenameComputerRequest, $crate::__reexports::talos_types::NodeInfo, [], obj, normal, none);
            (ComputerDelete, "computer/delete", delete_computer, $crate::__reexports::talos_types::DeleteComputerRequest, $crate::__reexports::talos_types::DeleteComputerResponse, [], obj, normal, none);
            (ComputerSetStatus, "computer/setStatus", set_computer_status, $crate::__reexports::talos_types::SetComputerStatusRequest, $crate::__reexports::talos_types::NodeInfo, [], obj, normal, none);
            (ComputerRotateCredential, "computer/rotateCredential", rotate_computer_credential, $crate::__reexports::talos_types::RotateCredentialRequest, $crate::__reexports::talos_types::NodeCredential, [], obj, normal, none);
            (ProfileRead, "profile/read", read_profile, $crate::__reexports::talos_types::ProfileReadRequest, $crate::__reexports::talos_types::ProfileReadResponse, [], obj, normal, opt_node_id);
            (TrajectoryCapabilities, "trajectory/capabilities", trajectory_capabilities, Option<()>, $crate::__reexports::talos_agent_api::trajectory::TrajectoryCapabilitiesResponse, [#[ts(type = "null")]], null, normal, none);
            (TrajectoryReadTurn, "trajectory/readTurn", read_turn_trajectory, $crate::__reexports::talos_agent_api::trajectory::TrajectoryReadTurnRequest, $crate::__reexports::talos_agent_api::trajectory::TrajectoryReadTurnResponse, [], obj, file, none);
            (TrajectoryReadRequest, "trajectory/readRequest", read_request_trajectory, $crate::__reexports::talos_agent_api::trajectory::TrajectoryReadModelRequestRequest, $crate::__reexports::talos_agent_api::trajectory::TrajectoryReadModelRequestResponse, [], obj, file, none);
            (TrajectoryReadTool, "trajectory/readTool", read_tool_trajectory, $crate::__reexports::talos_agent_api::trajectory::TrajectoryReadToolRequest, $crate::__reexports::talos_agent_api::trajectory::TrajectoryReadToolResponse, [], obj, file, none);
            (TrajectoryReadPayload, "trajectory/readPayload", read_trajectory_payload, $crate::__reexports::talos_agent_api::trajectory::TrajectoryReadPayloadRequest, $crate::__reexports::talos_agent_api::trajectory::TrajectoryReadPayloadResponse, [], obj, file, none);
            (SessionCount, "session/count", count_sessions, $crate::__reexports::talos_types::SessionCountRequest, $crate::__reexports::talos_types::SessionCountResponse, [], obj, normal, none);
            (SessionList, "session/list", list_sessions, $crate::__reexports::talos_types::SessionListRequest, $crate::__reexports::talos_types::SessionListResponse, [], obj, normal, opt_node_id);
            (SessionGet, "session/get", get_session, $crate::__reexports::talos_types::SessionGetRequest, $crate::__reexports::talos_types::SessionGetResponse, [], obj, normal, none);
            (SessionPatch, "session/patch", patch_session, $crate::__reexports::talos_types::SessionPatchRequest, $crate::__reexports::talos_types::SessionUpdateResponse, [], obj, normal, none);
            (SessionDelete, "session/delete", delete_session, $crate::__reexports::talos_types::SessionDeleteRequest, $crate::__reexports::talos_types::SessionDeleteResponse, [], obj, normal, none);
            (SessionClose, "session/close", close_session, $crate::__reexports::talos_types::SessionCloseRequest, $crate::__reexports::talos_types::SessionCloseResponse, [], obj, normal, none);
            (SessionCompact, "session/compact", compact_session, $crate::__reexports::talos_types::SessionCompactRequest, $crate::__reexports::talos_types::SessionCompactResponse, [], obj, normal, none);
            (SessionClear, "session/clear", clear_session, $crate::__reexports::talos_types::SessionClearRequest, $crate::__reexports::talos_types::SessionClearResponse, [], obj, normal, none);
            (SessionFork, "session/fork", fork_session, $crate::__reexports::talos_types::SessionForkRequest, $crate::__reexports::talos_types::SessionInfo, [], obj, normal, none);
            (SessionSend, "session/send", send_session_message, $crate::__reexports::talos_types::SessionSendRequest, $crate::__reexports::talos_types::SessionSendResponse, [], obj, normal, none);
            (SessionRebuildView, "session/rebuildView", rebuild_session_view, $crate::__reexports::talos_types::SessionRebuildViewRequest, $crate::__reexports::talos_types::SessionRebuildViewResponse, [], obj, normal, none);
            (SessionActivity, "session/activity", session_activity, $crate::__reexports::talos_types::SessionActivityParams, $crate::__reexports::talos_types::SessionActivityResponse, [], obj, normal, none);
            (SwarmStart, "swarm/start", start_swarm, $crate::__reexports::talos_types::swarm::SwarmStartRequest, $crate::__reexports::talos_types::swarm::TaskSnapshot, [], obj, normal, none);
            (SwarmList, "swarm/list", list_swarms, $crate::__reexports::talos_types::swarm::SwarmListRequest, $crate::__reexports::talos_types::swarm::SwarmListResponse, [], obj, normal, none);
            (SwarmGet, "swarm/get", get_swarm, $crate::__reexports::talos_types::swarm::SwarmGetRequest, $crate::__reexports::talos_types::swarm::TaskSnapshot, [], obj, normal, none);
            (SwarmBoardList, "swarm/board/list", list_swarm_board, $crate::__reexports::talos_types::swarm::SwarmBoardListRequest, $crate::__reexports::talos_types::swarm::BoardPage, [], obj, normal, none);
            (SwarmDecide, "swarm/decide", decide_swarm, $crate::__reexports::talos_types::swarm::SwarmDecideRequest, $crate::__reexports::talos_types::swarm::TaskSnapshot, [], obj, normal, none);
            (SessionSideChat, "session/sideChat", session_side_chat, $crate::__reexports::talos_types::SessionSideChatRequest, $crate::__reexports::talos_types::AgentTurnRef, [], obj, normal, none);
            (SessionSubagents, "session/subagents", get_session_subagents, $crate::__reexports::talos_types::SessionSubagentsRequest, $crate::__reexports::talos_types::SessionSubagentsResponse, [], obj, normal, none);
            (SessionActiveTurn, "session/active_turn", get_active_turn, $crate::__reexports::talos_types::SessionActiveTurnRequest, $crate::__reexports::talos_agent_api::SessionActiveTurnResponse, [], obj, normal, none);
            (SessionHistory, "session/history", get_session_history, $crate::__reexports::talos_types::SessionHistoryRequest, $crate::__reexports::talos_agent_api::SessionHistoryResponse, [], obj, normal, none);
            (TimelineRecover, "timeline/recover", recover_timeline, $crate::__reexports::talos_types::RecoverTimelineRequest, $crate::__reexports::talos_agent_api::RecoverTimelineResponse, [], obj, normal, none);
            (ProjectCreate, "project/create", create_project, $crate::__reexports::talos_types::ProjectCreateRequest, $crate::__reexports::talos_types::ProjectCreateResponse, [], obj, normal, opt_node_id);
            (ProjectList, "project/list", list_projects, $crate::__reexports::talos_types::ProjectListRequest, $crate::__reexports::talos_types::ProjectListResponse, [], obj, normal, opt_node_id);
            (ProjectRead, "project/read", get_project, $crate::__reexports::talos_types::ProjectReadRequest, $crate::__reexports::talos_types::ProjectReadResponse, [], obj, normal, none);
            (ProjectPatch, "project/patch", patch_project, $crate::__reexports::talos_types::ProjectPatchRequest, $crate::__reexports::talos_types::ProjectPatchResponse, [], obj, normal, none);
            (ProjectDelete, "project/delete", delete_project, $crate::__reexports::talos_types::ProjectDeleteRequest, $crate::__reexports::talos_types::ProjectDeleteResponse, [], obj, normal, none);
            (GitWorktreeManage, "git/worktree/manage", manage_git_worktree, $crate::__reexports::talos_types::GitWorktreeRequest, $crate::__reexports::talos_types::GitWorktreeResponse, [], obj, normal, none);
            (GitWorktreeInventoryList, "git/worktree/inventory/list", list_git_worktree_inventory, $crate::__reexports::talos_types::WorktreeInventoryListRequest, $crate::__reexports::talos_types::WorktreeInventoryListResponse, [], obj, normal, opt_node_id);
            (GitWorktreeInventoryRemove, "git/worktree/inventory/remove", remove_git_worktree_inventory, $crate::__reexports::talos_types::WorktreeInventoryRemoveRequest, $crate::__reexports::talos_types::WorktreeInventoryRemoveResponse, [], obj, normal, opt_node_id);
            (GitCheckoutRead, "git/checkout/read", read_git_checkout, $crate::__reexports::talos_types::GitCheckoutRequest, $crate::__reexports::talos_types::GitCheckoutResponse, [], obj, normal, none);
            (FsDirectoryRead, "fs/directory/read", read_fs_directory, $crate::__reexports::talos_types::FsDirectoryReadRequest, $crate::__reexports::talos_types::FsDirectoryReadResponse, [], obj, normal, opt_node_id);
            (FsDirectoryCreate, "fs/directory/create", create_fs_directory, $crate::__reexports::talos_types::FsDirectoryCreateRequest, $crate::__reexports::talos_types::FsDirectoryCreateResponse, [], obj, normal, opt_node_id);
            (TurnStart, "turn/start", start_turn, $crate::__reexports::talos_types::StartTurnRequest, $crate::__reexports::talos_types::StartTurnResponse, [], obj, normal, opt_node_id);
            (TurnInterrupt, "turn/interrupt", interrupt_turn, $crate::__reexports::talos_agent_api::InterruptTurnRequest, $crate::__reexports::talos_agent_api::InterruptTurnResponse, [], obj, normal, none);
            (TurnInput, "turn/input", submit_turn_input, $crate::__reexports::talos_agent_api::SubmitTurnInputRequest, $crate::__reexports::talos_agent_api::SubmitTurnInputResponse, [], obj, normal, none);
            (TurnWithdrawInput, "turn/withdrawInput", withdraw_turn_input, $crate::__reexports::talos_agent_api::WithdrawTurnInputRequest, $crate::__reexports::talos_agent_api::WithdrawTurnInputResponse, [], obj, normal, none);
            (TurnRetry, "turn/retry", retry_turn, $crate::__reexports::talos_types::RetryTurnRequest, $crate::__reexports::talos_types::StartTurnResponse, [], obj, normal, none);
            (MessageQueueAdd, "messageQueue/add", add_queued_message, $crate::__reexports::talos_types::MessageQueueAddRequest, $crate::__reexports::talos_types::MessageQueue, [], obj, normal, none);
            (MessageQueueList, "messageQueue/list", list_message_queue, $crate::__reexports::talos_types::MessageQueueListRequest, $crate::__reexports::talos_types::MessageQueue, [], obj, normal, none);
            (MessageQueueUpdate, "messageQueue/update", update_queued_message, $crate::__reexports::talos_types::MessageQueueUpdateRequest, $crate::__reexports::talos_types::MessageQueue, [], obj, normal, none);
            (MessageQueueDelete, "messageQueue/delete", delete_queued_message, $crate::__reexports::talos_types::MessageQueueDeleteRequest, $crate::__reexports::talos_types::MessageQueue, [], obj, normal, none);
            (MessageQueueReorder, "messageQueue/reorder", reorder_message_queue, $crate::__reexports::talos_types::MessageQueueReorderRequest, $crate::__reexports::talos_types::MessageQueue, [], obj, normal, none);
            (MessageQueueStart, "messageQueue/start", start_queued_message, $crate::__reexports::talos_types::MessageQueueStartRequest, $crate::__reexports::talos_types::StartTurnResponse, [], obj, normal, none);
            (EventSubscribe, "event/subscribe", subscribe_timeline, $crate::__reexports::talos_types::SubscribeTimelineRequest, $crate::__reexports::talos_types::SubscribeTimelineResponse, [], obj, normal, none);
            (EventUnsubscribe, "event/unsubscribe", unsubscribe_timeline, $crate::__reexports::talos_types::EventUnsubscribeRequest, $crate::__reexports::talos_types::EventUnsubscribeResponse, [], obj, normal, none);
            (ModelList, "model/list", list_models, $crate::__reexports::talos_types::ModelListRequest, $crate::__reexports::talos_types::ModelListResponse, [], obj, normal, opt_node_id);
            (ConfigGet, "config/get", get_config, $crate::__reexports::talos_types::ConfigGetRequest, $crate::__reexports::talos_types::ConfigResponse, [], obj, normal, opt_node_id);
            (ConfigUpdate, "config/update", update_config, $crate::__reexports::talos_types::ConfigUpdateRequest, $crate::__reexports::talos_types::ConfigResponse, [], obj, normal, opt_node_id);
            (ConfigReload, "config/reload", reload_config, $crate::__reexports::talos_types::ConfigReloadRequest, $crate::__reexports::talos_types::ConfigReloadResponse, [], obj, normal, opt_node_id);
            (ArtifactPublish, "artifact/publish", publish_artifact, $crate::__reexports::ArtifactPublishParams, $crate::__reexports::talos_types::ArtifactPublishResponse, [], obj, file, none);
            (ArtifactList, "artifact/list", list_artifacts, $crate::__reexports::talos_types::ArtifactListRequest, $crate::__reexports::talos_types::ArtifactListResponse, [], obj, normal, none);
            (FileUpload, "file/upload", upload_file, $crate::__reexports::FileUploadParams, $crate::__reexports::talos_types::FileUploadResponse, [], obj, file, none);
            (FileList, "file/list", list_files, $crate::__reexports::talos_types::FileListRequest, $crate::__reexports::talos_types::FileListResponse, [], obj, normal, none);
            (FileRead, "file/read", read_file, $crate::__reexports::talos_types::FileReadRequest, $crate::__reexports::talos_types::FileReadResponse, [], obj, normal, none);
            (FileContent, "file/content", read_file_content, $crate::__reexports::talos_types::FileReadRequest, $crate::__reexports::talos_types::FileContentResponse, [], obj, file, none);
            (FilePreviewPrepare, "file/preview/prepare", prepare_file_preview, $crate::__reexports::talos_types::FilePreviewPrepareRequest, $crate::__reexports::talos_types::FilePreviewDescriptor, [], obj, normal, preview_source);
            (FilePreviewRead, "file/preview/read", read_file_preview, $crate::__reexports::talos_types::FilePreviewReadRequest, $crate::__reexports::talos_types::FilePreviewContent, [], obj, file, none);
            (FilePreviewClose, "file/preview/close", close_file_preview, $crate::__reexports::talos_types::FilePreviewCloseRequest, $crate::__reexports::talos_types::FilePreviewCloseResponse, [], obj, normal, none);
            (FileUpdate, "file/update", update_file, $crate::__reexports::talos_types::FileUpdateRequest, $crate::__reexports::talos_types::FileUpdateResponse, [], obj, normal, none);
            (FileDelete, "file/delete", delete_file, $crate::__reexports::talos_types::FileDeleteRequest, $crate::__reexports::talos_types::FileDeleteResponse, [], obj, normal, none);
            (MemoryFileList, "memory/file/list", list_memory_files, $crate::__reexports::talos_types::MemoryFileListRequest, $crate::__reexports::talos_types::MemoryFileListResponse, [], obj, normal, opt_node_id);
            (MemoryFileRead, "memory/file/read", read_memory_file, $crate::__reexports::talos_types::MemoryFileReadRequest, $crate::__reexports::talos_types::MemoryFileReadResponse, [], obj, normal, opt_node_id);
            (MemoryFileWrite, "memory/file/write", write_memory_file, $crate::__reexports::talos_types::MemoryFileWriteRequest, $crate::__reexports::talos_types::MemoryFileWriteResponse, [], obj, normal, opt_node_id);
            (WorkspaceInfo, "workspace/info", workspace_info, $crate::__reexports::talos_types::WorkspaceInfoRequest, $crate::__reexports::talos_types::WorkspaceInfoResponse, [], obj, normal, opt_node_id);
            (WorkspaceDocList, "workspace/doc/list", list_workspace_docs, $crate::__reexports::talos_types::WorkspaceDocListRequest, $crate::__reexports::talos_types::WorkspaceDocListResponse, [], obj, normal, opt_node_id);
            (WorkspaceDocRead, "workspace/doc/read", read_workspace_doc, $crate::__reexports::talos_types::WorkspaceDocReadRequest, $crate::__reexports::talos_types::WorkspaceDocReadResponse, [], obj, normal, opt_node_id);
            (WorkspaceDocWrite, "workspace/doc/write", write_workspace_doc, $crate::__reexports::talos_types::WorkspaceDocWriteRequest, $crate::__reexports::talos_types::WorkspaceDocWriteResponse, [], obj, normal, opt_node_id);
            (SkillsList, "skills/list", list_skills, $crate::__reexports::talos_types::SkillsListRequest, $crate::__reexports::talos_types::SkillsListResponse, [], obj, normal, opt_node_id);
            (SkillsRefresh, "skills/refresh", refresh_skills, $crate::__reexports::talos_types::SkillsRefreshRequest, $crate::__reexports::talos_types::SkillsListResponse, [], obj, normal, opt_node_id);
            (SkillsSuggest, "skills/suggest", suggest_skills, $crate::__reexports::talos_types::SkillsSuggestRequest, $crate::__reexports::talos_types::SkillsSuggestResponse, [], obj, normal, opt_node_id);
            (SkillsRead, "skills/read", read_skill, $crate::__reexports::talos_types::SkillsReadRequest, $crate::__reexports::talos_types::SkillsReadResponse, [], obj, normal, opt_node_id);
            (SkillsResolve, "skills/resolve", resolve_skills, $crate::__reexports::talos_types::SkillsResolveRequest, $crate::__reexports::talos_types::SkillsResolveResponse, [], obj, normal, opt_node_id);
            (PluginSourceList, "plugin/source/list", list_plugin_sources, $crate::__reexports::talos_types::PluginSourceListRequest, $crate::__reexports::talos_types::PluginSourceListResponse, [], obj, normal, opt_node_id);
            (PluginSourceAdd, "plugin/source/add", add_plugin_source, $crate::__reexports::talos_types::PluginSourceAddRequest, $crate::__reexports::talos_types::PluginSourceAddResponse, [], obj, normal, opt_node_id);
            (PluginSourceRefresh, "plugin/source/refresh", refresh_plugin_source, $crate::__reexports::talos_types::PluginSourceRefreshRequest, $crate::__reexports::talos_types::PluginSourceRefreshResponse, [], obj, normal, opt_node_id);
            (PluginSourceRemove, "plugin/source/remove", remove_plugin_source, $crate::__reexports::talos_types::PluginSourceRemoveRequest, $crate::__reexports::talos_types::PluginSourceRemoveResponse, [], obj, normal, opt_node_id);
            (PluginSearch, "plugin/search", search_plugins, $crate::__reexports::talos_types::PluginSearchRequest, $crate::__reexports::talos_types::PluginSearchResponse, [], obj, normal, opt_node_id);
            (Browser, "browser/operate", browser, $crate::__reexports::talos_types::BrowserRequest, $crate::__reexports::talos_types::BrowserSnapshot, [], obj, normal, opt_node_id);
            (DesktopOpen, "desktop/open", open_desktop, $crate::__reexports::talos_types::DesktopOpenRequest, $crate::__reexports::talos_types::DesktopViewGrant, [], obj, normal, req_node_id);
            (McpServerList, "mcp/server/list", list_mcp_servers, $crate::__reexports::talos_types::McpServerListRequest, $crate::__reexports::talos_types::McpServerListResponse, [], obj, normal, opt_node_id);
            (McpCredentialsUpdate, "mcp/server/credentials/update", update_mcp_credentials, $crate::__reexports::talos_types::McpCredentialsUpdateRequest, $crate::__reexports::talos_types::McpAuthenticationResponse, [], obj, normal, opt_node_id);
            (McpAuthenticationStart, "mcp/server/auth/start", start_mcp_authentication, $crate::__reexports::talos_types::McpAuthenticationStartRequest, $crate::__reexports::talos_types::McpAuthenticationStartResponse, [], obj, normal, opt_node_id);
            (McpAuthenticationRead, "mcp/server/auth/read", read_mcp_authentication, $crate::__reexports::talos_types::McpAuthenticationReadRequest, $crate::__reexports::talos_types::McpAuthenticationResponse, [], obj, normal, opt_node_id);
            (McpServerImport, "mcp/server/import", import_mcp_server, $crate::__reexports::talos_types::McpServerImportRequest, $crate::__reexports::talos_types::PluginInstallResponse, [], obj, normal, opt_node_id);
            (PluginList, "plugin/list", list_plugins, $crate::__reexports::talos_types::PluginListRequest, $crate::__reexports::talos_types::PluginListResponse, [], obj, normal, opt_node_id);
            (PluginRead, "plugin/read", read_plugin, $crate::__reexports::talos_types::PluginReadRequest, $crate::__reexports::talos_types::PluginReadResponse, [], obj, normal, opt_node_id);
            (PluginInstall, "plugin/install", install_plugin, $crate::__reexports::talos_types::PluginInstallRequest, $crate::__reexports::talos_types::PluginInstallResponse, [], obj, normal, opt_node_id);
            (PluginUpdate, "plugin/update", update_plugin, $crate::__reexports::talos_types::PluginUpdateRequest, $crate::__reexports::talos_types::PluginUpdateResponse, [], obj, normal, opt_node_id);
            (PluginUninstall, "plugin/uninstall", uninstall_plugin, $crate::__reexports::talos_types::PluginUninstallRequest, $crate::__reexports::talos_types::PluginUninstallResponse, [], obj, normal, opt_node_id);
            (PluginEnable, "plugin/enable", enable_plugin, $crate::__reexports::talos_types::PluginEnableRequest, $crate::__reexports::talos_types::PluginEnableResponse, [], obj, normal, opt_node_id);
            (PluginDisable, "plugin/disable", disable_plugin, $crate::__reexports::talos_types::PluginDisableRequest, $crate::__reexports::talos_types::PluginDisableResponse, [], obj, normal, opt_node_id);
            (AuthLogout, "auth/logout", logout, $crate::__reexports::talos_types::AuthLogoutRequest, $crate::__reexports::talos_types::AuthLogoutResponse, [], obj, normal, none);
            (AuthLoginStart, "auth/login/start", start_cloud_login, $crate::__reexports::talos_auth::CloudLoginStartRequest, $crate::__reexports::talos_auth::CloudLoginStartResponse, [], obj, normal, none);
            (AuthLoginStatus, "auth/login/status", cloud_login_status, $crate::__reexports::talos_auth::CloudLoginStatusRequest, $crate::__reexports::talos_auth::CloudLoginStatusResponse, [], obj, normal, none);
            (AuthLoginCancel, "auth/login/cancel", cancel_cloud_login, $crate::__reexports::talos_auth::CloudLoginCancelRequest, $crate::__reexports::talos_types::CloudLoginCancelResponse, [], obj, normal, none);
            (AuthSessionRead, "auth/session/read", read_auth_session, $crate::__reexports::talos_types::AuthSessionReadRequest, $crate::__reexports::talos_types::AuthSessionReadResponse, [], obj, normal, none);
            (AuthSessionClear, "auth/session/clear", clear_auth_session, $crate::__reexports::talos_types::AuthSessionClearRequest, $crate::__reexports::talos_types::AuthSessionClearResponse, [], obj, normal, none);
            (UserCurrent, "user/current", current_user, $crate::__reexports::talos_types::UserCurrentRequest, $crate::__reexports::talos_types::UserCurrentResponse, [], obj, normal, none);
            (MemoryEntryList, "memory/entry/list", list_memory_entries, $crate::__reexports::talos_types::MemoryEntryListRequest, $crate::__reexports::talos_types::MemoryEntryListResponse, [], obj, normal, opt_node_id);
            (MemorySearch, "memory/search", search_memory, $crate::__reexports::talos_types::MemorySearchRequest, $crate::__reexports::talos_types::MemorySearchResponse, [], obj, normal, opt_node_id);
            (MemoryGet, "memory/get", get_memory, $crate::__reexports::talos_types::MemoryGetRequest, $crate::__reexports::talos_types::MemoryGetResponse, [], obj, normal, opt_node_id);
        }
    };
}

/// Create a consumer-local classifier for exceptional Gateway method variants.
#[macro_export]
macro_rules! gateway_method_policy {
    ($name:ident, $default:ident; $($policy:ident: $($variant:ident),+ $(,)?;)*) => {
        $crate::gateway_method_policy!(@define $name, $default; ($); $($policy: $($variant),+;)*);
    };
    (@define $name:ident, $default:ident; ($d:tt); $($policy:ident: $($variant:ident),+ $(,)?;)*) => {
        macro_rules! $name {
            $(
                $(
                    ($variant, $d cb:ident, $d($d row:tt)*) => {
                        $d cb! { @policy $policy $d($d row)* }
                    };
                )+
            )*
            ($d variant:ident, $d cb:ident, $d($d row:tt)*) => {
                $d cb! { @policy $default $d($d row)* }
            };
        }
    };
}
