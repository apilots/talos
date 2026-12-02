//! Talos Rust SDK facade.
//!
//! The SDK exposes the local JSON-RPC stdio client used by CLI, TUI, Desktop,
//! and protocol integration tests.

pub mod app_server;
mod contract;
mod login;

pub use app_server::{AppServerClient, AppServerClientConfig, AppServerOwnership};
pub use contract::{
    AutomationChangeStream, GatewayClient, MessageQueueChangeStream, TimelineEventStream,
    TimelineStreamSubscription,
};
pub use login::{now_ms, open_external_url};
pub use talos_agent_api::{
    ActiveTurnSnapshot, ActiveTurnState, AgentActivityScope, AgentActivityTarget,
    AgentAssistantText, AgentAssistantTextPhase, AgentAttachment, AgentAttachmentRole,
    AgentBackgroundWork, AgentContextCompaction, AgentContextCompactionDelta, AgentEvent,
    AgentEventPayload, AgentExecutionSummary, AgentExternalTokenUsage, AgentForegroundState,
    AgentInterruptOutcome, AgentMediaSource, AgentMessage, AgentMessageBlock,
    AgentMessageBlockCompleted, AgentMessageBlockContent, AgentMessageBlockDelta,
    AgentMessageBlockDeltaContent, AgentMessageBlockStarted, AgentMessageBlockStatus,
    AgentMessageRole, AgentMessageStarted, AgentMessageStatus, AgentPendingInput, AgentReasoning,
    AgentResourceReference, AgentRunFailure, AgentRunMetrics, AgentRunOutput, AgentRunResult,
    AgentSessionActivity, AgentSessionActivityCursor, AgentSessionActivityEvent, AgentSessionChild,
    AgentSessionCompaction, AgentSessionCompactionStatus, AgentSessionConnectionState,
    AgentSessionCost, AgentSessionMessage, AgentSessionMessageKind, AgentSessionNotice,
    AgentSessionNoticeSeverity, AgentSessionPlan, AgentSessionPlanContent, AgentSessionPlanEntry,
    AgentSessionPlanPriority, AgentSessionPlanStatus, AgentSessionPresentation,
    AgentSessionTerminal, AgentSessionTool, AgentSessionToolStatus, AgentSessionUsage,
    AgentStopReason, AgentSystemNotice, AgentTerminalExitStatus, AgentTerminalSize, AgentToolCall,
    AgentToolCallArguments, AgentToolCallArgumentsDelta, AgentToolLocation, AgentToolProgress,
    AgentToolReference, AgentToolResult, AgentTurnCompleted, AgentTurnFailed, AgentTurnStarted,
    AgentUserContent, AgentUserInput, CancelSessionActivityRequest, InterruptTurnRequest,
    InterruptTurnResponse, RecoverTimelineResponse, RespondSessionActivityRequest,
    SessionActiveTurnResponse, SessionActiveTurnStatus, SessionActivityRequest,
    SessionHistoryResponse, SessionHistoryTurn, SubmitTurnInput, SubmitTurnInputRequest,
    SubmitTurnInputResponse, SystemNoticeContent, TimelineActiveTurn, TimelineCursorStatus,
    TimelineEvent, TimelineEventPayload, TimelineReplay, TimelineSystemNotice,
};
pub use talos_agent_api::{
    AgentNativeArchiveFilter, AgentNativeAuthAccount, AgentNativeAuthState,
    AgentNativeAvailableCommand, AgentNativeCommandInput, AgentNativeConfigCategory,
    AgentNativeConfigChoice, AgentNativeConfigChoices, AgentNativeConfigGroup,
    AgentNativeConfigKind, AgentNativeConfigOption, AgentNativeConfigValue, AgentNativeCursor,
    AgentNativeCursorAnchor, AgentNativeCursorCapabilities, AgentNativeCursorPosition,
    AgentNativeInitialConfigOption, AgentNativeLlmProtocol, AgentNativeProviderConfig,
    AgentNativeProviderInfo, AgentNativeSessionCapabilities, AgentNativeSessionCommand,
    AgentNativeSessionInfo, AgentNativeSessionResult, AgentNativeSessionState,
    AgentNativeSessionStatus, AgentNativeSessionTarget, AgentNativeStopReason,
    NativeSessionRequest, SessionCreateRequest,
};
pub use talos_app_protocol::events::timeline_event_method;
pub use talos_auth::{
    AuthResponse, CloudLoginCancelRequest, CloudLoginClientKind, CloudLoginStartRequest,
    CloudLoginStartResponse, CloudLoginStatusRequest, CloudLoginStatusResponse, UserDto, UserRole,
};
pub use talos_error::{ApiError, ErrorCode, TalosError, TalosResult};
pub use talos_types::talos::{
    ContextCompactionMetrics, ContextCompactionOutcome, ContextCompactionStage,
    ContextCompactionTrigger, DynamicToolArguments, JsonContentValue, SessionSourceProvider,
    SessionSourceType, StopReason, TalosContentItem, TalosTimelineNoticeLevel,
    TalosToolProgressKind, TokenUsage, ToolArguments, ToolExecutionResult, TurnExecutionMetrics,
};
pub use talos_types::RecoverTimelineRequest;
pub use talos_types::{
    AgentPath, AgentTreeNode, AgentTreeSnapshot, AgentTurnRef, AuthLogoutRequest,
    AuthLogoutResponse, AuthSessionClearRequest, AuthSessionClearResponse, AuthSessionReadRequest,
    AuthSessionReadResponse, AuthSessionSnapshot, AuthSessionUserSnapshot,
    CloudLoginCancelResponse, CollaborationToolResult, ConfigDeleteRequest, ConfigDeleteResponse,
    ConfigGetRequest, ConfigReloadRequest, ConfigReloadResponse, ConfigResponse,
    ConfigUpdateRequest, ConfigValue, ContextUsage, CustomProviderConfig, DocUpdateRequest,
    DynamicToolResult, EventUnsubscribeRequest, EventUnsubscribeResponse, ExpectedFileVersion,
    ExternalFormChoice, ExternalFormField, ExternalFormFieldKind, ExternalFormParams,
    ExternalFormResponse, ExternalFormValue, ExternalInteractionScope, ExternalPermissionOption,
    ExternalPermissionOptionKind, ExternalPermissionParams, ExternalPermissionResponse,
    ExternalPermissionSubject, ExternalStringFormat, ExternalUrlParams, ExternalUrlResponse,
    FileDeleteRequest, FileDeleteResponse, FileInfo, FileListRequest, FileListResponse,
    FileReadRequest, FileReadResponse, FileScope, FileUpdateRequest, FileUpdateResponse,
    FileUploadRequest, FileUploadResponse, FsDirectoryCreateRequest, FsDirectoryReadRequest,
    FsDirectoryReadResponse, LlmConfig, LlmProtocol, MemoryFileDetail, MemoryFileListRequest,
    MemoryFileListResponse, MemoryFileReadRequest, MemoryFileReadResponse, MemoryFileSummary,
    MemoryFileWriteRequest, MemoryFileWriteResponse, MemoryGetRequest, MemoryGetResponse,
    MemoryImportance, MemoryInfo, MemoryKind, MemorySearchHit, MemorySearchRequest,
    MemorySearchResponse, MemorySourceInfo, MessageQueue, MessageQueueAddRequest,
    MessageQueueChangedNotification, MessageQueueDeleteRequest, MessageQueueListRequest,
    MessageQueueReorderRequest, MessageQueueStartRequest, MessageQueueUpdateRequest,
    ModelCostConfig, ModelInfo, ModelInputKind, ModelListRequest, ModelListResponse,
    ModelReadiness, ModelRef, ModelSelection, ModelSelectionCapabilities, ModelSpeed,
    OptionalCurrentDirectoryPatch, PendingUserAction, ProfileDailyUsage, ProfileModelUsage,
    ProfileReadRequest, ProfileReadResponse, ProjectCreateRequest, ProjectCreateResponse,
    ProjectDeleteRequest, ProjectDeleteResponse, ProjectInfo, ProjectListRequest,
    ProjectListResponse, ProjectPatch, ProjectPatchRequest, ProjectPatchResponse,
    ProjectReadRequest, ProjectReadResponse, ProjectStatus, ProjectStatusState,
    ProjectUnavailableReason, ProviderConfig, ProviderKeyStatus, ProviderModelConfig,
    ProviderProtocolCapabilities, QuestionAnswer, QuestionOption, QuestionParams, QueuedMessage,
    ReasoningControl, ReasoningEffort, ReasoningReplay, RetryTurnRequest, SandboxApprovalDecision,
    SandboxApprovalParams, SandboxApprovalPresentation, SandboxApprovalReason, SendMessageResult,
    SessionActiveTurnRequest, SessionClearRequest, SessionClearResponse, SessionCloseRequest,
    SessionCloseResponse, SessionCompactRequest, SessionCompactResponse, SessionConf,
    SessionDeleteRequest, SessionDeleteResponse, SessionGetRequest, SessionGetResponse,
    SessionHistoryRequest, SessionHistorySort, SessionInfo, SessionKind, SessionListEntry,
    SessionListRequest, SessionListResponse, SessionPatchRequest, SessionRebuildViewRequest,
    SessionRebuildViewResponse, SessionUpdateResponse, SessionUsage, StartTurnRequest,
    StartTurnResponse, SubagentOutcome, SubagentRef, SubagentSnapshot, SubagentSpawnResult,
    SubagentUpdate, SubagentUpdateKind, SubscribeTimelineRequest, SubscribeTimelineResponse,
    TimelineUserActionEvent, TurnCommandStatus, UserActionParams, UserActionResponse,
    UserActionState, UserCurrentRequest, UserCurrentResponse, UserPermissionMode, WorkspaceDocInfo,
    WorkspaceDocKind, WorkspaceDocListRequest, WorkspaceDocListResponse, WorkspaceDocReadRequest,
    WorkspaceDocReadResponse, WorkspaceDocSummary, WorkspaceDocWriteRequest,
    WorkspaceDocWriteResponse, WorkspaceInfoRequest, WorkspaceInfoResponse,
};
pub use talos_types::{
    ComputerListRequest, ComputerListResponse, CreateNodeRequest, CreatedNode,
    DeleteComputerRequest, DeleteComputerResponse, GetNodeRequest, LocalComputerResponse,
    MarketplaceSource, MarketplaceSourceInput, McpServerInfo, McpServerListRequest,
    McpServerListResponse, McpServerStatus, NodeCredential, NodeInfo, Plugin, PluginDefinition,
    PluginDisableRequest, PluginDisableResponse, PluginDocument, PluginDocumentMediaType,
    PluginDocumentRef, PluginDocumentRole, PluginEnableRequest, PluginEnableResponse,
    PluginInstall, PluginInstallConflictPolicy, PluginInstallId, PluginInstallRequest,
    PluginInstallResponse, PluginInstallSource, PluginInstallTarget, PluginKind, PluginListRequest,
    PluginListResponse, PluginListStatusFilter, PluginMetadata, PluginReadRequest,
    PluginReadResponse, PluginSearchRefreshPolicy, PluginSearchRequest, PluginSearchResponse,
    PluginSearchStatusFilter, PluginSourceAddRequest, PluginSourceAddResponse,
    PluginSourceListRequest, PluginSourceListResponse, PluginSourceRefreshRequest,
    PluginSourceRefreshResponse, PluginSourceRemoveRequest, PluginSourceRemoveResponse,
    PluginStatus, PluginUninstallRequest, PluginUninstallResponse, PluginUpdateConflictPolicy,
    PluginUpdateRequest, PluginUpdateResponse, RenameComputerRequest, RotateCredentialRequest,
    SetComputerStatusRequest, SkillPlugin,
};
pub use talos_types::{
    DeleteManagedWorkerRequest, ManagedWorkerActionRequest, ManagedWorkerDiskQuota,
    ManagedWorkerInfo, ManagedWorkerOperation, ManagedWorkerPhase, ManagedWorkerResponse,
};
pub use talos_types::{
    SkillDocument, SkillLoadError, SkillMetadata, SkillScope, SkillSelector, SkillSuggestion,
    SkillSummary, SkillWarning, SkillsListRequest, SkillsListResponse, SkillsReadRequest,
    SkillsReadResponse, SkillsRefreshRequest, SkillsResolveRequest, SkillsResolveResponse,
    SkillsSuggestRequest, SkillsSuggestResponse,
};

pub async fn connect_app_server(config: AppServerClientConfig) -> TalosResult<AppServerClient> {
    AppServerClient::connect(config).await
}

pub async fn connect_app_server_from_env() -> TalosResult<AppServerClient> {
    AppServerClient::connect(AppServerClientConfig::from_env()?).await
}

/// Authorized file metadata and decoded content returned by the SDK.
pub struct FileDownloadResponse {
    pub file: FileInfo,
    pub data: bytes::Bytes,
}

pub use talos_types::{
    McpAuthentication, McpAuthenticationReadRequest, McpAuthenticationResponse,
    McpAuthenticationStartRequest, McpAuthenticationStartResponse, McpAuthenticationState,
    McpCredentialBinding, McpCredentialValues, McpCredentialsChange, McpCredentialsUpdateRequest,
    McpDefinitionRef, McpOAuthConfig, McpServerImportRequest,
};

pub use talos_types::{
    BrowserControlState, BrowserDisplayCapability, BrowserOperation, BrowserReadiness,
    BrowserRequest, BrowserSnapshot, BrowserTarget, DesktopOpenRequest, DesktopViewGrant,
};

pub use talos_agent_api::trajectory;

// Shared public automation facts and command semantics; runtime identities stay internal.
pub use talos_types::{
    automation_command_catalog, resolve_automation_command, AutomationAction,
    AutomationChangedNotification, AutomationCommand, AutomationCommandCatalogRequest,
    AutomationCommandCatalogResponse, AutomationCommandDescriptor, AutomationCommandResolveRequest,
    AutomationCommandResolveResponse, AutomationControlResult, AutomationEffect,
    AutomationInputOrigin, AutomationListEntry, AutomationListRequest, AutomationListResponse,
    AutomationListScope, AutomationMode, AutomationObjectRef, AutomationRequest,
    AutomationTurnOrigin, BuiltinJobAction, BuiltinJobControlRequest, BuiltinJobId, BuiltinJobInfo,
    BuiltinJobListRequest, BuiltinJobListResponse, BuiltinJobOutcome, GoalAction, GoalPauseReason,
    GoalStatus, LoopAction, LoopSchedule, LoopStatus, LoopStopReason, LoopWakeDecision,
    QueuedMessageSource, SessionAutomationReadRequest, SessionAutomationSnapshot, SessionGoal,
    SessionLoop,
};
