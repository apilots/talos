use schemars::schema::{InstanceType, Schema, SchemaObject};
use schemars::{gen::SchemaGenerator, JsonSchema};
use serde::Serialize;

mod agents;
pub use agents::generate_typescript as generate_agents_typescript;
mod automation;
mod browser;
mod desktop;
mod file_preview;
mod gateway_client;
mod subagents;
mod user_action;
pub use browser::generate_typescript as generate_browser_typescript;
pub use desktop::generate_typescript as generate_desktop_typescript;
pub use file_preview::generate_typescript as generate_file_preview_typescript;
pub use gateway_client::{
    generate_typescript as generate_gateway_client_typescript,
    http_route_specs as gateway_http_route_specs, GatewayHttpRouteSpec,
};
pub use subagents::generate_typescript as generate_subagents_typescript;
pub use user_action::generate_typescript as generate_user_action_typescript;
mod error_codes;
use error_codes::{export_app_server_error_code, export_error_code_runtime_enum};
mod typescript;
pub use automation::generate_typescript as generate_automation_typescript;
use typescript::export;

use crate::errors::AppServerErrorBody;
use crate::jsonrpc::JsonRpcMessage;
use crate::notifications::ServerNotification;
use crate::requests::{ClientRequestParams, InitializeResponse};
use crate::server_requests::ServerRequest;

pub fn json_value_schema(_generator: &mut schemars::gen::SchemaGenerator) -> Schema {
    Schema::Bool(true)
}

#[derive(Serialize, JsonSchema)]
pub struct AppProtocolSchemaRoot {
    pub agent_list_response: talos_types::AgentListResponse,
    pub agent_provider_list_response: talos_types::AgentProviderListResponse,
    pub agent_info: talos_types::AgentInfo,
    pub agent_delete_response: talos_types::AgentDeleteResponse,

    pub jsonrpc_message: JsonRpcMessage,
    pub client_request_params: ClientRequestParams,
    pub server_notification: ServerNotification,
    pub server_request: ServerRequest,
    pub error: AppServerErrorBody,
    pub delete_computer_response: talos_types::DeleteComputerResponse,
    pub local_computer_response: talos_types::LocalComputerResponse,
    pub computer_list_response: talos_types::ComputerListResponse,
    pub desktop_computer_identity_response: talos_types::DesktopComputerIdentityResponse,
    pub node_info: talos_types::NodeInfo,
    pub created_node: talos_types::CreatedNode,
    pub node_credential: talos_types::NodeCredential,
    pub profile_read_response: talos_types::ProfileReadResponse,
    pub session_rebuild_view_response: talos_types::SessionRebuildViewResponse,
    pub session_get_response: talos_types::SessionGetResponse,
    pub session_count_response: talos_types::SessionCountResponse,
    pub session_list_response: talos_types::SessionListResponse,
    pub start_turn_request: talos_types::StartTurnRequest,
    pub start_turn_response: talos_types::StartTurnResponse,
    pub retry_turn_request: talos_types::RetryTurnRequest,
    pub interrupt_turn_request: talos_agent_api::InterruptTurnRequest,
    pub interrupt_turn_response: talos_agent_api::InterruptTurnResponse,
    pub submit_turn_input_request: talos_agent_api::SubmitTurnInputRequest,
    pub submit_turn_input_response: talos_agent_api::SubmitTurnInputResponse,
    pub automation_mode: talos_types::AutomationMode,
    pub loop_schedule: talos_types::LoopSchedule,
    pub goal_status: talos_types::GoalStatus,
    pub goal_pause_reason: talos_types::GoalPauseReason,
    pub loop_status: talos_types::LoopStatus,
    pub loop_stop_reason: talos_types::LoopStopReason,
    pub session_goal: talos_types::SessionGoal,
    pub session_loop: talos_types::SessionLoop,
    pub automation_turn_origin: talos_types::AutomationTurnOrigin,
    pub automation_input_origin: talos_types::AutomationInputOrigin,
    pub session_automation_snapshot: talos_types::SessionAutomationSnapshot,
    pub session_automation_read_request: talos_types::SessionAutomationReadRequest,
    pub automation_list_entry: talos_types::AutomationListEntry,
    pub automation_list_scope: talos_types::AutomationListScope,
    pub automation_list_request: talos_types::AutomationListRequest,
    pub automation_list_response: talos_types::AutomationListResponse,
    pub automation_changed_notification: talos_types::AutomationChangedNotification,
    pub automation_action: talos_types::AutomationAction,
    pub goal_action: talos_types::GoalAction,
    pub loop_action: talos_types::LoopAction,
    pub loop_wake_decision: talos_types::LoopWakeDecision,
    pub automation_request: talos_types::AutomationRequest,
    pub automation_effect: talos_types::AutomationEffect,
    pub automation_control_result: talos_types::AutomationControlResult,
    pub automation_object_ref: talos_types::AutomationObjectRef,
    pub automation_command_descriptor: talos_types::AutomationCommandDescriptor,
    pub automation_command_catalog_request: talos_types::AutomationCommandCatalogRequest,
    pub automation_command_catalog_response: talos_types::AutomationCommandCatalogResponse,
    pub automation_command: talos_types::AutomationCommand,
    pub automation_command_resolve_request: talos_types::AutomationCommandResolveRequest,
    pub automation_command_resolve_response: talos_types::AutomationCommandResolveResponse,
    pub builtin_job_id: talos_types::BuiltinJobId,
    pub builtin_job_action: talos_types::BuiltinJobAction,
    pub builtin_job_outcome: talos_types::BuiltinJobOutcome,
    pub builtin_job_info: talos_types::BuiltinJobInfo,
    pub builtin_job_list_request: talos_types::BuiltinJobListRequest,
    pub builtin_job_list_response: talos_types::BuiltinJobListResponse,
    pub builtin_job_control_request: talos_types::BuiltinJobControlRequest,
    pub queued_message_source: talos_types::QueuedMessageSource,
    pub message_queue: talos_types::MessageQueue,
    pub message_queue_add_request: talos_types::MessageQueueAddRequest,
    pub message_queue_list_request: talos_types::MessageQueueListRequest,
    pub message_queue_update_request: talos_types::MessageQueueUpdateRequest,
    pub message_queue_delete_request: talos_types::MessageQueueDeleteRequest,
    pub message_queue_reorder_request: talos_types::MessageQueueReorderRequest,
    pub message_queue_start_request: talos_types::MessageQueueStartRequest,
    pub message_queue_changed_notification: talos_types::MessageQueueChangedNotification,
    pub subscribe_timeline_request: talos_types::SubscribeTimelineRequest,
    pub subscribe_timeline_response: talos_types::SubscribeTimelineResponse,
    pub recover_timeline_request: talos_types::RecoverTimelineRequest,
    pub timeline_event: talos_agent_api::TimelineEvent,
    pub collaboration_tool_result: talos_types::CollaborationToolResult,
    pub initialize_response: InitializeResponse,
    pub trajectory_capabilities_response:
        talos_agent_api::trajectory::TrajectoryCapabilitiesResponse,
    pub trajectory_readturn_response: talos_agent_api::trajectory::TrajectoryReadTurnResponse,
    pub trajectory_readrequest_response:
        talos_agent_api::trajectory::TrajectoryReadModelRequestResponse,
    pub trajectory_readtool_response: talos_agent_api::trajectory::TrajectoryReadToolResponse,
    pub trajectory_readpayload_response: talos_agent_api::trajectory::TrajectoryReadPayloadResponse,
    pub trajectory_payload: talos_agent_api::trajectory::TrajectoryPayload,
    pub session_activity_response: talos_types::SessionActivityResponse,
    pub swarm_task_snapshot: talos_types::swarm::TaskSnapshot,
    pub swarm_board_page: talos_types::swarm::BoardPage,
    pub session_subagents_response: talos_types::SessionSubagentsResponse,
    pub session_history_response: talos_agent_api::SessionHistoryResponse,
    pub session_active_turn_response: talos_agent_api::SessionActiveTurnResponse,
    pub pending_user_action: talos_types::PendingUserAction,
    pub timeline_recovery_response: talos_agent_api::RecoverTimelineResponse,
    pub event_unsubscribe_response: talos_types::EventUnsubscribeResponse,
    pub auth_logout_response: talos_types::AuthLogoutResponse,
    pub cloud_login_start_response: talos_auth::CloudLoginStartResponse,
    pub cloud_login_status_response: talos_auth::CloudLoginStatusResponse,
    pub cloud_login_cancel_response: talos_types::CloudLoginCancelResponse,
    pub auth_session_read_response: talos_types::AuthSessionReadResponse,
    pub auth_session_clear_response: talos_types::AuthSessionClearResponse,
    pub user_current_response: talos_types::UserCurrentResponse,
    pub file_upload_response: talos_types::FileUploadResponse,
    pub mcp_authentication_start_response: talos_types::McpAuthenticationStartResponse,
    pub mcp_authentication_response: talos_types::McpAuthenticationResponse,
    pub browser_host_response: talos_types::BrowserHostResponse,
    pub browser_snapshot: talos_types::BrowserSnapshot,
    pub desktop_view_grant: talos_types::DesktopViewGrant,
    pub desktop_open_request: talos_types::DesktopOpenRequest,
    pub mcp_server_list_response: talos_types::McpServerListResponse,
    pub file_list_response: talos_types::FileListResponse,
    pub file_read_response: talos_types::FileReadResponse,
    pub file_content_response: talos_types::FileContentResponse,
    pub file_preview_prepare_response: talos_types::FilePreviewDescriptor,
    pub file_preview_read_response: talos_types::FilePreviewContent,
    pub file_preview_close_response: talos_types::FilePreviewCloseResponse,

    pub file_update_response: talos_types::FileUpdateResponse,
    pub file_delete_response: talos_types::FileDeleteResponse,
    pub session_update_response: talos_types::SessionUpdateResponse,
    pub session_delete_response: talos_types::SessionDeleteResponse,
    pub session_close_response: talos_types::SessionCloseResponse,
    pub session_compact_response: talos_types::SessionCompactResponse,
    pub session_send_response: talos_types::SessionSendResponse,
    pub session_clear_response: talos_types::SessionClearResponse,
    pub session_info: talos_types::SessionInfo,
    pub project_create_response: talos_types::ProjectCreateResponse,
    pub project_list_response: talos_types::ProjectListResponse,
    pub project_read_response: talos_types::ProjectReadResponse,
    pub project_patch_response: talos_types::ProjectPatchResponse,
    pub project_delete_response: talos_types::ProjectDeleteResponse,
    pub git_checkout_response: talos_types::GitCheckoutResponse,
    pub git_worktree_response: talos_types::GitWorktreeResponse,
    pub fs_directory_read_response: talos_types::FsDirectoryReadResponse,
    pub fs_directory_create_response: talos_types::FsDirectoryCreateResponse,
    pub model_list_response: talos_types::ModelListResponse,
    pub config_response: talos_types::ConfigResponse,
    pub config_delete_response: talos_types::ConfigDeleteResponse,
    pub config_reload_response: talos_types::ConfigReloadResponse,
    pub memory_file_list_response: talos_types::MemoryFileListResponse,
    pub memory_file_read_response: talos_types::MemoryFileReadResponse,
    pub memory_file_write_response: talos_types::MemoryFileWriteResponse,
    pub workspace_info_response: talos_types::WorkspaceInfoResponse,
    pub workspace_doc_list_response: talos_types::WorkspaceDocListResponse,
    pub workspace_doc_read_response: talos_types::WorkspaceDocReadResponse,
    pub workspace_doc_write_response: talos_types::WorkspaceDocWriteResponse,
    pub skills_list_response: talos_types::SkillsListResponse,
    pub skills_suggest_response: talos_types::SkillsSuggestResponse,
    pub skills_read_response: talos_types::SkillsReadResponse,
    pub skills_resolve_response: talos_types::SkillsResolveResponse,
    pub plugin_source_list_response: talos_types::PluginSourceListResponse,
    pub plugin_source_add_response: talos_types::PluginSourceAddResponse,
    pub plugin_source_refresh_response: talos_types::PluginSourceRefreshResponse,
    pub plugin_source_remove_response: talos_types::PluginSourceRemoveResponse,
    pub plugin_search_response: talos_types::PluginSearchResponse,
    pub plugin_install_response: talos_types::PluginInstallResponse,
    pub plugin_list_response: talos_types::PluginListResponse,
    pub plugin_read_response: talos_types::PluginReadResponse,
    pub plugin_update_response: talos_types::PluginUpdateResponse,
    pub plugin_uninstall_response: talos_types::PluginUninstallResponse,
    pub plugin_enable_response: talos_types::PluginEnableResponse,
    pub plugin_disable_response: talos_types::PluginDisableResponse,
    pub memory_entry_list_response: talos_types::MemoryEntryListResponse,
    pub memory_search_response: talos_types::MemorySearchResponse,
    pub memory_get_response: talos_types::MemoryGetResponse,
}

pub fn generate_json_schema() -> String {
    let mut generator = SchemaGenerator::default();
    generator.subschema_for::<gateway_client::GatewayRpcResults>();
    let schema = generator.into_root_schema_for::<AppProtocolSchemaRoot>();
    let mut value = serde_json::to_value(schema).expect("schema should serialize");
    value.sort_all_objects();
    serde_json::to_string_pretty(&value).expect("schema should format")
}

pub fn generate_typescript() -> String {
    let mut output =
        String::from("// This file is generated by talos-app-protocol. Do not edit.\n\n");
    output.push_str(&agents::imports());
    output.push_str(&automation::imports());
    output.push_str(&browser::imports());
    output.push_str(&desktop::imports());
    output.push_str(&file_preview::imports());
    output.push_str(&subagents::imports());
    output.push_str(&user_action::imports());
    output.push_str(&export::<crate::version::ProtocolVersion>());
    let version = serde_json::to_string(&crate::version::ProtocolVersion::CURRENT)
        .expect("serialize protocol version");
    output.push_str(&format!(
        "export const PROTOCOL_VERSION = {version} as const;\n\n"
    ));
    output.push_str(&export::<crate::jsonrpc::RequestId>());
    output.push_str(&export_app_server_error_code());
    output.push_str(&export::<crate::errors::AppServerErrorBody>());
    output.push_str(&export::<crate::requests::ClientMethod>());
    output.push_str(&export::<crate::requests::ClientRequestParams>());
    output.push_str(&export::<crate::requests::InitializeParams>());
    output.push_str(&export::<crate::requests::InitializeResponse>());
    output.push_str(&export::<crate::requests::ClientInfo>());
    output.push_str(&export::<crate::requests::ClientKind>());
    output.push_str(&export::<crate::requests::ServerInfo>());
    output.push_str(&export::<crate::requests::ServerCapabilities>());
    output.push_str(&export::<crate::requests::ClientCapabilities>());
    output.push_str(&export::<crate::requests::ActorCredentials>());
    output.push_str(&export::<crate::requests::ActorCredential>());
    output.push_str(&export::<crate::requests::FileUploadParams>());
    output.push_str(&export::<talos_types::ProfileReadRequest>());
    output.push_str(&export::<talos_types::ProfileReadResponse>());
    output.push_str(&export::<talos_types::ProfileDailyUsage>());
    output.push_str(&export::<talos_types::ProfileModelUsage>());
    output.push_str(&export::<talos_types::SessionCountRequest>());
    output.push_str(&export::<talos_types::SessionCountResponse>());
    output.push_str(&export::<talos_types::SessionListRequest>());
    output.push_str(&export::<talos_types::SessionListEntry>());
    output.push_str(&export::<talos_types::SessionListResponse>());
    output.push_str(&export::<talos_types::SessionGetRequest>());
    output.push_str(&export::<talos_types::SessionGetResponse>());
    output.push_str(&export::<talos_types::SessionPatchRequest>());
    output.push_str(&export::<talos_types::SessionUpdateResponse>());
    output.push_str(&export::<talos_types::SessionDeleteRequest>());
    output.push_str(&export::<talos_types::SessionDeleteResponse>());
    output.push_str(&export::<talos_types::SessionCloseRequest>());
    output.push_str(&export::<talos_types::SessionCloseResponse>());
    output.push_str(&export::<talos_types::SessionCompactRequest>());
    output.push_str(&export::<talos_types::SessionCompactResponse>());
    output.push_str(&export::<talos_types::SessionSendInput>());
    output.push_str(&export::<talos_types::SessionSendRequest>());
    output.push_str(&export::<talos_types::SessionSendResponse>());
    output.push_str(&export::<talos_types::SessionHistoryInput>());
    output.push_str(&export::<talos_types::SessionMessageAuthor>());
    output.push_str(&export::<talos_types::SessionClearRequest>());
    output.push_str(&export::<talos_types::SessionClearResponse>());
    output.push_str(&export::<talos_types::SessionForkRequest>());
    output.push_str(&export::<talos_types::SessionRebuildViewRequest>());
    output.push_str(&export::<talos_types::SessionRebuildViewResponse>());
    output.push_str(&export::<talos_types::SessionInfo>());
    output.push_str(&export::<talos_types::SessionUsage>());
    output.push_str(&export::<talos_types::ContextUsage>());
    output.push_str(&export::<talos_types::UserPermissionMode>());
    output.push_str(&export::<talos_types::PendingUserAction>());
    output.push_str(&export::<talos_types::UserActionParams>());
    output.push_str(&export::<talos_types::UserActionResponse>());
    output.push_str(&export::<talos_types::TimelineUserActionEvent>());
    output.push_str(&export::<talos_types::SessionActiveTurnRequest>());
    output.push_str(&export::<talos_agent_api::SessionActiveTurnResponse>());
    output.push_str(&export::<talos_agent_api::SessionActiveTurnStatus>());
    output.push_str(&export::<
        talos_agent_api::SessionActiveTurnChangedNotification,
    >());
    output.push_str(&export::<talos_agent_api::trajectory::PayloadRef>());
    output.push_str(&export::<
        talos_agent_api::trajectory::TrajectoryCapabilitiesResponse,
    >());
    output.push_str(&export::<
        talos_agent_api::trajectory::TrajectoryReadTurnRequest,
    >());
    output.push_str(&export::<talos_agent_api::trajectory::ClockSegment>());
    output.push_str(&export::<talos_agent_api::trajectory::ClockRelation>());
    output.push_str(&export::<talos_types::ToolExecutionMetrics>());
    output.push_str(&export::<talos_agent_api::trajectory::LlmCallMetrics>());
    output.push_str(&export::<talos_agent_api::trajectory::ModelCallState>());
    output.push_str(&export::<talos_agent_api::trajectory::ModelCallRecord>());
    output.push_str(&export::<talos_agent_api::trajectory::ModelRequestPurpose>());
    output.push_str(&export::<talos_agent_api::trajectory::ModelRequestTrace>());
    output.push_str(&export::<talos_agent_api::trajectory::TrajectoryTool>());
    output.push_str(&export::<talos_agent_api::trajectory::TrajectoryEntry>());
    output.push_str(&export::<
        talos_agent_api::trajectory::TrajectoryReadTurnResponse,
    >());
    output.push_str(&export::<
        talos_agent_api::trajectory::TrajectoryReadModelRequestRequest,
    >());
    output.push_str(&export::<talos_agent_api::trajectory::ModelCallOutput>());
    output.push_str(&export::<
        talos_agent_api::trajectory::TrajectoryReadModelRequestResponse,
    >());
    output.push_str(&export::<
        talos_agent_api::trajectory::TrajectoryReadToolRequest,
    >());
    output.push_str(&export::<talos_agent_api::trajectory::ToolInputUsageKind>());
    output.push_str(&export::<talos_agent_api::trajectory::ToolInputUsage>());
    output.push_str(&export::<
        talos_agent_api::trajectory::TrajectoryReadToolResponse,
    >());
    output.push_str(&export::<talos_agent_api::trajectory::SnapshotAttachmentKind>());
    output.push_str(&export::<talos_agent_api::trajectory::SnapshotAvailability>());
    output.push_str(&export::<talos_agent_api::trajectory::SnapshotAttachment>());
    output.push_str(&export::<talos_agent_api::trajectory::SnapshotCacheControl>());
    output.push_str(&export::<talos_agent_api::trajectory::SnapshotToolCall>());
    output.push_str(&export::<talos_agent_api::trajectory::SnapshotInputKind>());
    output.push_str(&export::<talos_agent_api::trajectory::SnapshotInputSource>());
    output.push_str(&export::<talos_agent_api::trajectory::SnapshotInputAdmission>());
    output.push_str(&export::<talos_agent_api::trajectory::SnapshotInputOrigin>());
    output.push_str(&export::<talos_agent_api::trajectory::SnapshotRole>());
    output.push_str(&export::<talos_agent_api::trajectory::SnapshotReasoningPart>());
    output.push_str(&export::<talos_agent_api::trajectory::SnapshotMessage>());
    output.push_str(&export::<talos_agent_api::trajectory::SnapshotToolDefinition>());
    output.push_str(&export::<talos_agent_api::trajectory::SnapshotToolChoice>());
    output.push_str(&export::<
        talos_agent_api::trajectory::NormalizedRequestOptions,
    >());
    output.push_str(&export::<talos_agent_api::trajectory::ResponsePart>());
    output.push_str(&export::<talos_agent_api::trajectory::TrajectoryPayload>());
    output.push_str(&export::<
        talos_agent_api::trajectory::TrajectoryReadPayloadRequest,
    >());
    output.push_str(&export::<
        talos_agent_api::trajectory::TrajectoryReadPayloadResponse,
    >());
    output.push_str(&export::<
        talos_agent_api::trajectory::TrajectoryPayloadEncoding,
    >());
    output.push_str(&export::<talos_types::swarm::SwarmPlan>());
    output.push_str(&export::<talos_types::swarm::PlanMember>());
    output.push_str(&export::<talos_types::swarm::MemberRole>());
    output.push_str(&export::<talos_types::swarm::Revision>());
    output.push_str(&export::<talos_types::swarm::BoardPageRequest>());
    output.push_str(&export::<talos_types::swarm::BoardPost>());
    output.push_str(&export::<talos_types::swarm::BoardPage>());
    output.push_str(&export::<talos_types::swarm::TaskStatus>());
    output.push_str(&export::<talos_types::swarm::Reservation>());
    output.push_str(&export::<talos_types::swarm::TaskSnapshot>());
    output.push_str(&export::<talos_types::swarm::OwnerAction>());
    output.push_str(&export::<talos_types::swarm::PlanDecision>());
    output.push_str(&export::<talos_types::swarm::SwarmGetRequest>());
    output.push_str(&export::<talos_types::swarm::SwarmBoardListRequest>());
    output.push_str(&export::<talos_types::swarm::SwarmDecideRequest>());
    output.push_str(&export::<talos_types::SessionSubagentsRequest>());
    output.push_str(&export::<talos_types::SessionSubagentsResponse>());
    output.push_str(&export::<talos_types::SessionSubagent>());
    output.push_str(&export::<talos_types::SessionSubagentStatus>());
    output.push_str(&export::<talos_types::SessionHistorySort>());

    output.push_str(&export::<talos_types::SessionHistoryRequest>());
    output.push_str(&export::<talos_agent_api::SessionHistoryResponse>());
    output.push_str(&export::<talos_agent_api::SessionHistoryTurn>());
    output.push_str(&export::<talos_agent_api::AgentRunResult>());
    output.push_str(&export::<talos_agent_api::AgentRunOutput>());
    output.push_str(&export::<talos_agent_api::AgentRunFailure>());
    output.push_str(&export::<talos_agent_api::RecoverTimelineResponse>());
    output.push_str(&export::<talos_agent_api::TimelineReplay>());
    output.push_str(&export::<talos_agent_api::TimelineCursorStatus>());
    output.push_str(&export::<talos_agent_api::TimelineActiveTurn>());
    output.push_str(&export::<talos_agent_api::ActiveTurnSnapshot>());
    output.push_str(&export::<talos_agent_api::ActiveTurnState>());
    output.push_str(&export::<talos_types::NodeOperatingSystem>());
    output.push_str(&export::<talos_types::NodeNetworkInterface>());
    output.push_str(&export::<talos_types::NodeSystemInfo>());
    output.push_str(&export::<talos_types::NodeInfo>());
    output.push_str(&export::<talos_types::NodeMode>());
    output.push_str(&export::<talos_types::NodeStatus>());
    output.push_str(&export::<talos_types::NodeHealth>());
    output.push_str(&export::<talos_types::NodeCredential>());
    output.push_str(&export::<talos_types::CreatedNode>());
    output.push_str(&export::<talos_types::CreateNodeRequest>());
    output.push_str(&export::<talos_types::GetNodeRequest>());
    output.push_str(&export::<talos_types::RotateCredentialRequest>());
    output.push_str(&export::<talos_types::LocalComputerResponse>());
    output.push_str(&export::<talos_types::ComputerListRequest>());
    output.push_str(&export::<talos_types::ComputerListResponse>());
    output.push_str(&export::<talos_types::RenameComputerRequest>());
    output.push_str(&export::<talos_types::DeleteComputerRequest>());
    output.push_str(&export::<talos_types::DeleteComputerResponse>());
    output.push_str(&export::<talos_types::SetComputerStatusRequest>());
    output.push_str(&export::<talos_types::ProjectCreateRequest>());
    output.push_str(&export::<talos_types::ProjectCreateResponse>());
    output.push_str(&export::<talos_types::ProjectListRequest>());
    output.push_str(&export::<talos_types::ProjectListResponse>());
    output.push_str(&export::<talos_types::ProjectReadRequest>());
    output.push_str(&export::<talos_types::ProjectReadResponse>());
    output.push_str(&export::<talos_types::ProjectPatchRequest>());
    output.push_str(&export::<talos_types::ProjectPatchResponse>());
    output.push_str(&export::<talos_types::ProjectDeleteRequest>());
    output.push_str(&export::<talos_types::ProjectDeleteResponse>());
    output.push_str(&export::<talos_types::ProjectInfo>());
    output.push_str(&export::<talos_types::ProjectStatus>());
    output.push_str(&export::<talos_types::ProjectStatusState>());
    output.push_str(&export::<talos_types::ProjectUnavailableReason>());
    output.push_str(&export::<talos_types::ProjectPatch>());
    output.push_str(&export::<talos_types::GitWorktreeRequest>());
    output.push_str(&export::<talos_types::GitWorktreeResponse>());
    output.push_str(&export::<talos_types::WorktreeEntry>());
    output.push_str(&export::<talos_types::GitCheckoutRequest>());
    output.push_str(&export::<talos_types::GitCheckoutSource>());
    output.push_str(&export::<talos_types::GitCheckoutResponse>());
    output.push_str(&export::<talos_types::GitCheckoutContext>());
    output.push_str(&export::<talos_types::GitBranchRef>());
    output.push_str(&export::<talos_types::GitBranchKind>());
    output.push_str(&export::<talos_types::FsDirectoryReadRequest>());
    output.push_str(&export::<talos_types::FsDirectoryReadResponse>());
    output.push_str(&export::<talos_types::FsDirectoryCreateRequest>());
    output.push_str(&export::<talos_types::FsDirectorySnapshot>());
    output.push_str(&export::<talos_types::FsDirectoryEntry>());
    output.push_str(&export::<talos_types::FsEntryKind>());
    output.push_str(&export::<talos_types::FsDirectoryCreateResponse>());
    output.push_str(&export::<talos_types::GitPlacement>());
    output.push_str(&export::<talos_types::StartTurnRequest>());
    output.push_str(&export::<talos_types::StartTurnResponse>());
    output.push_str(&export::<talos_types::RetryTurnRequest>());
    output.push_str(&export::<talos_agent_api::InterruptTurnRequest>());
    output.push_str(&export::<talos_agent_api::InterruptTurnResponse>());
    output.push_str(&export::<talos_agent_api::AgentInterruptOutcome>());
    output.push_str(&export::<talos_agent_api::SubmitTurnInput>());
    output.push_str(&export::<talos_agent_api::SubmitTurnInputRequest>());
    output.push_str(&export::<talos_agent_api::SubmitTurnInputResponse>());
    output.push_str(&export::<talos_types::QueuedMessage>());
    output.push_str(&export::<talos_types::QueuedMessageSource>());
    output.push_str(&export::<talos_types::MessageQueue>());
    output.push_str(&export::<talos_types::MessageQueueAddRequest>());
    output.push_str(&export::<talos_types::MessageQueueListRequest>());
    output.push_str(&export::<talos_types::MessageQueueUpdateRequest>());
    output.push_str(&export::<talos_types::MessageQueueDeleteRequest>());
    output.push_str(&export::<talos_types::MessageQueueReorderRequest>());
    output.push_str(&export::<talos_types::MessageQueueStartRequest>());
    output.push_str(&export::<talos_types::MessageQueueChangedNotification>());
    output.push_str(&export::<talos_types::SubscribeTimelineRequest>());
    output.push_str(&export::<talos_types::SubscribeTimelineResponse>());
    output.push_str(&export::<talos_types::RecoverTimelineRequest>());
    output.push_str(&export::<talos_types::TurnCommandStatus>());
    output.push_str(&export::<talos_types::talos::SessionSourceType>());
    output.push_str(&export::<talos_types::talos::SessionSourceProvider>());
    output.push_str(&export::<talos_types::talos::TalosSessionEnvironment>());
    output.push_str(&export::<talos_types::talos::TalosConnectionMode>());
    output.push_str(&export::<talos_types::EventUnsubscribeRequest>());
    output.push_str(&export::<talos_types::EventUnsubscribeResponse>());
    output.push_str(&export::<talos_types::ReasoningReset>());
    output.push_str(&export::<talos_types::ModelInfo>());
    output.push_str(&export::<talos_types::ModelRef>());
    output.push_str(&export::<talos_types::ModelSelection>());
    output.push_str(&export::<talos_types::ModelSelectionCapabilities>());
    output.push_str(&export::<talos_types::ReasoningControl>());
    output.push_str(&export::<talos_types::ReasoningReplay>());
    output.push_str(&export::<talos_types::LlmConfig>());
    output.push_str(&export::<talos_types::CustomProviderConfig>());
    output.push_str(&export::<talos_types::ProviderHttpTimeouts>());
    output.push_str(&export::<talos_types::ProviderConfig>());
    output.push_str(&export::<talos_types::ProviderModelConfig>());
    output.push_str(&export::<talos_types::LlmProtocol>());
    output.push_str(&export::<talos_types::ReasoningEffort>());
    output.push_str(&export::<talos_types::ModelSpeed>());
    output.push_str(&export::<talos_types::ModelInputKind>());
    output.push_str(&export::<talos_types::ModelCostConfig>());
    output.push_str(&export::<talos_types::WebSearchToolConfig>());
    output.push_str(&export::<talos_types::WebSearchProviderConfig>());
    output.push_str(&export::<talos_types::WebSearchProviderRuntimeConfig>());
    output.push_str(&export::<talos_types::AgentProviderDefaults>());
    output.push_str(&export::<talos_types::ConfigPath>());
    output.push_str(&export::<talos_types::SessionMessageSendPolicy>());
    output.push_str(&export::<talos_types::ConfigGetRequest>());
    output.push_str(&export::<talos_types::ConfigUpdateRequest>());
    output.push_str(&export::<talos_types::ConfigResponse>());
    output.push_str(&export::<talos_types::ConfigDeleteRequest>());
    output.push_str(&export::<talos_types::ConfigDeleteResponse>());
    output.push_str(&export::<talos_types::ConfigReloadRequest>());
    output.push_str(&export::<talos_types::ConfigReloadResponse>());
    output.push_str(&export::<talos_types::ConfigValue>());
    output.push_str(&export::<talos_types::ModelReadiness>());
    output.push_str(&export::<talos_types::ProviderKeyStatus>());
    output.push_str(&export::<talos_types::ProviderProtocolCapabilities>());
    output.push_str(&export::<talos_types::FileScope>());
    output.push_str(&export::<talos_types::FileInfo>());
    output.push_str(&export::<talos_types::FileUploadRequest>());
    output.push_str(&export::<talos_types::FileUploadResponse>());
    output.push_str(&export::<talos_types::FileListRequest>());
    output.push_str(&export::<talos_types::FileListResponse>());
    output.push_str(&export::<talos_types::FileReadRequest>());
    output.push_str(&export::<talos_types::FileReadResponse>());
    output.push_str(&export::<talos_types::FileContentResponse>());

    output.push_str(&export::<talos_types::FileUpdateRequest>());
    output.push_str(&export::<talos_types::FileUpdateResponse>());
    output.push_str(&export::<talos_types::FileDeleteRequest>());
    output.push_str(&export::<talos_types::FileDeleteResponse>());
    output.push_str(&export::<talos_types::ExpectedFileVersion>());
    output.push_str(&export::<talos_types::DocUpdateRequest>());
    output.push_str(&export::<talos_types::MemoryFileListRequest>());
    output.push_str(&export::<talos_types::MemoryFileListResponse>());
    output.push_str(&export::<talos_types::MemoryFileReadRequest>());
    output.push_str(&export::<talos_types::MemoryFileReadResponse>());
    output.push_str(&export::<talos_types::MemoryFileWriteRequest>());
    output.push_str(&export::<talos_types::MemoryFileWriteResponse>());
    output.push_str(&export::<talos_types::MemoryFileSummary>());
    output.push_str(&export::<talos_types::MemoryFileDetail>());
    output.push_str(&export::<talos_types::MemoryKind>());
    output.push_str(&export::<talos_types::MemoryImportance>());
    output.push_str(&export::<talos_types::MemorySourceInfo>());
    output.push_str(&export::<talos_types::MemorySearchHit>());
    output.push_str(&export::<talos_types::MemoryEntryListResponse>());
    output.push_str(&export::<talos_types::MemorySearchResponse>());
    output.push_str(&export::<talos_types::MemoryInfo>());
    output.push_str(&export::<talos_types::MemoryGetResponse>());
    output.push_str(&export::<talos_types::WorkspaceInfoRequest>());
    output.push_str(&export::<talos_types::WorkspaceInfoResponse>());
    output.push_str(&export::<talos_types::WorkspaceDocListRequest>());
    output.push_str(&export::<talos_types::WorkspaceDocListResponse>());
    output.push_str(&export::<talos_types::WorkspaceDocReadRequest>());
    output.push_str(&export::<talos_types::WorkspaceDocReadResponse>());
    output.push_str(&export::<talos_types::WorkspaceDocWriteRequest>());
    output.push_str(&export::<talos_types::WorkspaceDocWriteResponse>());
    output.push_str(&export::<talos_types::WorkspaceDocKind>());
    output.push_str(&export::<talos_types::WorkspaceDocSummary>());
    output.push_str(&export::<talos_types::WorkspaceDocInfo>());
    output.push_str(&export::<talos_types::SkillsListRequest>());
    output.push_str(&export::<talos_types::SkillsRefreshRequest>());
    output.push_str(&export::<talos_types::SkillsSuggestRequest>());
    output.push_str(&export::<talos_types::SkillsReadRequest>());
    output.push_str(&export::<talos_types::SkillsResolveRequest>());
    output.push_str(&export::<talos_types::SkillSelector>());
    output.push_str(&export::<talos_types::SkillScope>());
    output.push_str(&export::<talos_types::SkillMetadata>());
    output.push_str(&export::<talos_types::SkillSummary>());
    output.push_str(&export::<talos_types::SkillSuggestion>());
    output.push_str(&export::<talos_types::SkillLoadErrorKind>());
    output.push_str(&export::<talos_types::SkillLoadError>());
    output.push_str(&export::<talos_types::SkillDocument>());
    output.push_str(&export::<talos_types::SkillWarningCode>());
    output.push_str(&export::<talos_types::SkillWarning>());
    output.push_str(&export::<talos_types::SkillsListResponse>());
    output.push_str(&export::<talos_types::SkillsReadResponse>());
    output.push_str(&export::<talos_types::SkillsSuggestResponse>());
    output.push_str(&export::<talos_types::SkillsResolveResponse>());
    output.push_str(&export::<talos_types::PluginSourceListRequest>());
    output.push_str(&export::<talos_types::PluginSourceListResponse>());
    output.push_str(&export::<talos_types::PluginSourceAddRequest>());
    output.push_str(&export::<talos_types::PluginSourceAddResponse>());
    output.push_str(&export::<talos_types::PluginSourceRefreshRequest>());
    output.push_str(&export::<talos_types::PluginSourceRefreshResponse>());
    output.push_str(&export::<talos_types::PluginSourceRemoveRequest>());
    output.push_str(&export::<talos_types::PluginSourceRemoveResponse>());
    output.push_str(&export::<talos_types::PluginSearchRequest>());
    output.push_str(&export::<talos_types::PluginSearchResponse>());
    output.push_str(&export::<talos_types::PluginSearchStatusFilter>());
    output.push_str(&export::<talos_types::PluginSearchRefreshPolicy>());
    output.push_str(&export::<talos_types::PluginListRequest>());
    output.push_str(&export::<talos_types::PluginListResponse>());
    output.push_str(&export::<talos_types::PluginListStatusFilter>());
    output.push_str(&export::<talos_types::PluginReadRequest>());
    output.push_str(&export::<talos_types::PluginReadResponse>());
    output.push_str(&export::<talos_types::PluginDocument>());
    output.push_str(&export::<talos_types::PluginDocumentRef>());
    output.push_str(&export::<talos_types::PluginDocumentRole>());
    output.push_str(&export::<talos_types::PluginDocumentMediaType>());
    output.push_str(&export::<talos_types::PluginInstallRequest>());
    output.push_str(&export::<talos_types::PluginInstallResponse>());
    output.push_str(&export::<talos_types::PluginInstallTarget>());
    output.push_str(&export::<talos_types::PluginInstallConflictPolicy>());
    output.push_str(&export::<talos_types::PluginUpdateRequest>());
    output.push_str(&export::<talos_types::PluginUpdateResponse>());
    output.push_str(&export::<talos_types::PluginUpdateConflictPolicy>());
    output.push_str(&export::<talos_types::PluginUninstallRequest>());
    output.push_str(&export::<talos_types::PluginUninstallResponse>());
    output.push_str(&export::<talos_types::PluginEnableRequest>());
    output.push_str(&export::<talos_types::PluginEnableResponse>());
    output.push_str(&export::<talos_types::PluginDisableRequest>());
    output.push_str(&export::<talos_types::PluginDisableResponse>());
    output.push_str(&export::<talos_types::MarketplaceSource>());
    output.push_str(&export::<talos_types::MarketplaceSourceId>());
    output.push_str(&export::<talos_types::MarketplaceSourceInput>());
    output.push_str(&export::<talos_types::MarketplaceSourceType>());
    output.push_str(&export::<talos_types::MarketplaceSourceKind>());
    output.push_str(&export::<talos_types::MarketplaceSourceLocation>());
    output.push_str(&export::<talos_types::Plugin>());
    output.push_str(&export::<talos_types::PluginMetadata>());
    output.push_str(&export::<talos_types::PluginId>());
    output.push_str(&export::<talos_types::PluginKind>());
    output.push_str(&export::<talos_types::PluginStatus>());
    output.push_str(&export::<talos_types::PluginInstall>());
    output.push_str(&export::<talos_types::PluginInstallId>());
    output.push_str(&export::<talos_types::PluginInstallSource>());
    output.push_str(&export::<talos_types::ContentDigest>());
    output.push_str(&export::<talos_types::ContentDigestAlgorithm>());
    output.push_str(&export::<talos_types::PluginDefinition>());
    output.push_str(&export::<talos_types::SkillPlugin>());
    output.push_str(&export::<talos_types::McpServerPlugin>());
    output.push_str(&export::<talos_types::McpServerDefinition>());
    output.push_str(&export::<talos_types::McpTransportDefinition>());
    output.push_str(&export::<talos_types::McpTransportKind>());
    output.push_str(&export::<talos_types::McpServerRuntimeDescriptor>());
    output.push_str(&export::<talos_types::McpServerSource>());
    output.push_str(&export::<talos_types::McpServerInfo>());
    output.push_str(&export::<talos_types::McpCredentialBinding>());
    output.push_str(&export::<talos_types::McpOAuthConfig>());
    output.push_str(&export::<talos_types::McpAuthenticationStartRequest>());
    output.push_str(&export::<talos_types::McpAuthenticationStartResponse>());
    output.push_str(&export::<talos_types::McpAuthentication>());
    output.push_str(&export::<talos_types::McpDefinitionRef>());
    output.push_str(&export::<talos_types::McpCredentialValues>());
    output.push_str(&export::<talos_types::McpCredentialsChange>());
    output.push_str(&export::<talos_types::McpCredentialsUpdateRequest>());
    output.push_str(&export::<talos_types::McpAuthenticationReadRequest>());
    output.push_str(&export::<talos_types::McpAuthenticationResponse>());
    output.push_str(&export::<talos_types::McpAuthenticationState>());
    output.push_str(&export::<talos_types::McpServerImportRequest>());
    output.push_str(&export::<talos_types::BrowserHostKind>());
    output.push_str(&export::<talos_types::BrowserTargetKind>());
    output.push_str(&export::<talos_types::BrowserReadiness>());
    output.push_str(&export::<talos_types::BrowserDisplayUnavailableReason>());
    output.push_str(&export::<talos_types::BrowserDisplayCapability>());
    output.push_str(&export::<talos_types::BrowserLocalOpenCapability>());
    output.push_str(&export::<talos_types::BrowserTarget>());
    output.push_str(&export::<talos_types::BrowserSuspensionReason>());
    output.push_str(&export::<talos_types::BrowserControlOwner>());
    output.push_str(&export::<talos_types::BrowserControlState>());
    output.push_str(&export::<talos_types::BrowserSnapshot>());
    output.push_str(&export::<talos_types::BrowserOperation>());
    output.push_str(&export::<talos_types::BrowserRequest>());
    output.push_str(&export::<talos_types::BrowserInputMode>());
    output.push_str(&export::<talos_types::McpServerListRequest>());
    output.push_str(&export::<talos_types::McpServerListResponse>());
    output.push_str(&export::<talos_types::McpServerStatus>());
    output.push_str(&export::<talos_types::McpToolDescriptor>());
    output.push_str(&export::<talos_types::McpResourceDescriptor>());
    output.push_str(&export::<talos_types::McpResourceTemplateDescriptor>());
    output.push_str(&export::<talos_types::McpCallToolRequest>());
    output.push_str(&export::<talos_types::McpCallToolResponse>());
    output.push_str(&export::<talos_types::McpContent>());
    output.push_str(&export::<talos_types::McpResourceContents>());
    output.push_str(&export::<talos_types::McpReadResourceRequest>());
    output.push_str(&export::<talos_types::McpReadResourceResponse>());
    output.push_str(&export::<talos_types::PackagePlugin>());
    output.push_str(&export::<talos_types::PackageKind>());
    output.push_str(&export::<talos_types::FeaturePlugin>());
    output.push_str(&export::<talos_types::FeatureKind>());
    output.push_str(&export::<talos_types::SkillManifest>());
    output.push_str(&export::<talos_types::SkillManifestMetadata>());
    output.push_str(&export::<talos_types::PluginWarning>());
    output.push_str(&export::<talos_types::PluginWarningCode>());
    output.push_str(&export::<talos_types::PluginConflictReason>());
    output.push_str(&export::<talos_types::AuthLogoutRequest>());
    output.push_str(&export::<talos_types::AuthLogoutResponse>());
    output.push_str(&export::<talos_auth::CloudLoginClientKind>());
    output.push_str(&export::<talos_auth::CloudLoginStartRequest>());
    output.push_str(&export::<talos_auth::CloudLoginStartResponse>());
    output.push_str(&export::<talos_auth::CloudLoginStatusRequest>());
    output.push_str(&export::<talos_auth::CloudLoginStatusResponse>());
    output.push_str(&export::<talos_auth::CloudLoginCancelRequest>());
    output.push_str(&export::<talos_types::CloudLoginCancelResponse>());
    output.push_str(&export::<talos_types::AuthSessionReadRequest>());
    output.push_str(&export::<talos_types::AuthSessionReadResponse>());
    output.push_str(&export::<talos_types::AuthSessionClearRequest>());
    output.push_str(&export::<talos_types::AuthSessionClearResponse>());
    output.push_str(&export::<talos_types::AuthSessionSnapshot>());
    output.push_str(&export::<talos_types::AuthSessionUserSnapshot>());
    output.push_str(&export::<talos_types::UserCurrentRequest>());
    output.push_str(&export::<talos_types::UserCurrentResponse>());
    output.push_str(&export::<talos_types::MemoryEntryListRequest>());
    output.push_str(&export::<talos_types::MemorySearchRequest>());
    output.push_str(&export::<talos_types::MemoryGetRequest>());
    output.push_str(&export::<talos_auth::UserRole>());
    output.push_str(&export::<talos_auth::UserType>());
    output.push_str(&export::<talos_auth::UserDto>());
    output.push_str(&export::<talos_types::OptionalCurrentDirectoryPatch>());
    output.push_str(&export::<talos_types::SessionConf>());
    output.push_str(&export::<talos_agent_api::TimelineEvent>());
    output.push_str(&export::<talos_agent_api::TimelineEventPayload>());
    output.push_str(&export::<talos_agent_api::TimelineSystemNotice>());
    output.push_str(&export::<talos_agent_api::GitPlacementAction>());
    output.push_str(&export::<talos_agent_api::GitPlacementStatus>());
    output.push_str(&export::<talos_agent_api::GitPlacementNotice>());
    output.push_str(&export::<talos_agent_api::SystemNoticeContent>());
    output.push_str(&export::<talos_agent_api::PromptWarningNotice>());
    output.push_str(&export::<talos_agent_api::PromptWarning>());
    output.push_str(&export::<talos_agent_api::PromptWarningFile>());
    output.push_str(&export::<talos_agent_api::AgentEvent>());
    output.push_str(&export::<talos_agent_api::AgentEventPayload>());
    output.push_str(&export::<talos_agent_api::AgentTurnStarted>());
    output.push_str(&export::<talos_agent_api::AgentMessageStarted>());
    output.push_str(&export::<talos_agent_api::AgentMessageBlockStarted>());
    output.push_str(&export::<talos_agent_api::AgentMessageBlockDelta>());
    output.push_str(&export::<talos_agent_api::AgentMessageBlockDeltaContent>());
    output.push_str(&export::<talos_agent_api::AgentMessageBlockCompleted>());
    output.push_str(&export::<talos_agent_api::AgentToolCallArgumentsDelta>());
    output.push_str(&export::<talos_agent_api::AgentContextCompactionDelta>());
    output.push_str(&export::<talos_agent_api::AgentPendingInput>());
    output.push_str(&export::<talos_agent_api::AgentRunMetrics>());
    output.push_str(&export::<talos_agent_api::AgentTurnCompleted>());
    output.push_str(&export::<talos_agent_api::AgentTurnFailed>());
    output.push_str(&export::<talos_agent_api::AgentStopReason>());
    output.push_str(&export::<talos_agent_api::AgentMessage>());
    output.push_str(&export::<talos_agent_api::AgentMessageRole>());
    output.push_str(&export::<talos_agent_api::AgentMessageStatus>());
    output.push_str(&export::<talos_agent_api::AgentMessageBlock>());
    output.push_str(&export::<talos_agent_api::AgentMessageBlockStatus>());
    output.push_str(&export::<talos_agent_api::AgentMessageBlockContent>());
    output.push_str(&export::<talos_agent_api::AgentUserInput>());
    output.push_str(&export::<talos_agent_api::AgentUserContent>());
    output.push_str(&export::<talos_agent_api::AgentMediaSource>());
    output.push_str(&export::<talos_agent_api::AgentReasoning>());
    output.push_str(&export::<talos_agent_api::AgentAssistantText>());
    output.push_str(&export::<talos_agent_api::AgentAssistantTextPhase>());
    output.push_str(&export::<talos_agent_api::AgentToolCall>());
    output.push_str(&export::<talos_agent_api::AgentToolCallArguments>());
    output.push_str(&export::<talos_agent_api::AgentToolProgress>());
    output.push_str(&export::<talos_agent_api::AgentToolResult>());
    output.push_str(&export::<talos_agent_api::AgentExecutionSummary>());
    output.push_str(&export::<talos_agent_api::AgentContextCompaction>());
    output.push_str(&export::<talos_agent_api::AgentSystemNotice>());
    output.push_str(&export::<talos_types::talos::TalosTimelineNoticeLevel>());
    output.push_str(&export::<talos_types::talos::ContextCompactionTrigger>());
    output.push_str(&export::<talos_types::talos::ContextCompactionStage>());
    output.push_str(&export::<talos_types::talos::ContextCompactionOutcome>());
    output.push_str(&export::<talos_types::talos::ContextCompactionMetrics>());
    output.push_str(&export::<talos_error::ErrorCode>());
    output.push_str(&export_error_code_runtime_enum());
    output.push_str(&export::<talos_error::ApiError>());
    output.push_str(&export::<talos_error::BrowserCapabilityOperation>());
    output.push_str(&export::<talos_error::BrowserCapabilityReason>());
    output.push_str(&export::<talos_error::AutomationRequestReason>());
    output.push_str(&export::<talos_error::SessionOwnerKind>());
    output.push_str(&export::<talos_error::ErrorLocalization>());
    output.push_str(&export::<
        talos_types::ApiResponse<talos_types::UserCurrentResponse>,
    >());
    output.push_str(&export::<talos_types::talos::JsonContentValue>());
    output.push_str(&export::<talos_types::talos::ToolArguments>());
    output.push_str(&export::<talos_types::talos::DynamicToolArguments>());
    output.push_str(&export::<talos_types::talos::ToolExecutionResult>());
    output.push_str(&export::<talos_types::talos::BashOutputCaptureStatus>());
    output.push_str(&export::<talos_types::talos::BashOutputLog>());
    output.push_str(&export::<talos_types::talos::TalosContentItem>());
    output.push_str(&export::<talos_types::talos::TalosToolTaskStatus>());
    output.push_str(&export::<talos_types::talos::TalosToolFileDiff>());
    output.push_str(&export::<talos_types::talos::TalosToolDiffHunk>());
    output.push_str(&export::<talos_types::talos::TalosToolDiffLine>());
    output.push_str(&export::<talos_types::talos::TalosToolSearchMatch>());
    output.push_str(&export::<talos_types::talos::TokenUsage>());
    output.push_str(&export::<talos_types::talos::TalosToolProgressKind>());
    output.push_str(&export::<crate::events::ConfigWarningEvent>());
    output.push_str(&export::<crate::events::SubscriptionTerminatedNotification>());
    output.push_str(&export::<crate::events::TimelineEventNotification>());
    output.push_str(&export::<crate::events::SubscriptionTerminatedEvent>());
    output.push_str(&export::<crate::events::SubscriptionTerminatedReason>());
    output.push_str(&export::<crate::events::SubscribedActiveTurnChanged>());
    output.push_str(&export::<crate::events::SubscribedMessageQueueChanged>());
    output.push_str(&export::<crate::events::SubscribedAutomationChanged>());
    output.push_str(&export::<crate::notifications::ServerNotification>());
    output.push_str(&export::<crate::notifications::InitializedNotification>());
    output.push_str(&export::<crate::server_requests::ServerRequest>());
    output.push_str(&export::<crate::server_requests::RequestUserInputParams>());
    output.push_str(&export::<crate::server_requests::RequestUserInputResponse>());
    output.push_str(&export::<crate::jsonrpc::JsonRpcRequest>());
    output.push_str(&export::<crate::jsonrpc::JsonRpcResponse>());
    output.push_str(&export::<crate::jsonrpc::JsonRpcNotification>());
    output.push_str(&export::<crate::jsonrpc::JsonRpcErrorResponse>());
    output.push_str(&export::<crate::jsonrpc::JsonRpcMessage>());
    let mut output = output
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n");
    output.truncate(output.trim_end().len());
    output.push('\n');
    output
}

pub fn string_schema() -> Schema {
    Schema::Object(SchemaObject {
        instance_type: Some(InstanceType::String.into()),
        ..Default::default()
    })
}

#[cfg(test)]
#[path = "schema_tests.rs"]
mod tests;
