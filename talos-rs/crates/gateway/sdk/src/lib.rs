//! Talos Rust SDK facade.
//!
//! Clients can use local JSON-RPC stdio or connect to a remote HTTP Gateway.

#![recursion_limit = "512"]

// Both the SDK trait and the App Server transport consume this selection.
// The embedded transport implements the same trait with its own routing policy.
// Initialization and Desktop IPC stay on their transports. Preview URLs and
// streaming belong to the Web and Desktop SDK adapters. The other manual entries
// adapt credentials, subscriptions, file bytes or parameterless calls.
talos_app_protocol::gateway_method_policy! {
    sdk_client_policy, standard;
    manual:
        Initialize, DesktopStreamOpen, DesktopStreamSend, DesktopStreamClose,
        DesktopComputerIdentity, DesktopComputerEnroll,
        FilePreviewPrepare, FilePreviewRead, FilePreviewClose, ComputerLocal,
        TrajectoryCapabilities,
        EventUnsubscribe, FileUpload, FileContent, ArtifactPublish, ArtifactList,
        AuthLogout, AuthLoginStatus, AuthSessionClear;
    file: FileList, FileRead, FileUpdate, FileDelete;
    trajectory: TrajectoryReadTurn, TrajectoryReadRequest, TrajectoryReadTool, TrajectoryReadPayload;
}

pub mod app_server;
pub mod computer_routes;
mod connection;
mod contract;
mod login;
pub use computer_routes::{
    ComputerConnectionManager, ComputerConnectionRegistry, ComputerRouteConfig, ComputerScopeKey,
    DefaultFailClosedPlatformAdapter, RemotePlatformAdapter, RemoteRouteTransport,
    RemoteTimelineSubscription, ReqwestRouteTransport, RouteError, ScopedComputerClient,
};
pub use connection::{
    connect_gateway, connect_harness, GatewayClientConfig, GatewayToken, LocalGatewayRegistration,
};
pub use talos_types::swarm::{
    SwarmBoardListRequest, SwarmDecideRequest, SwarmGetRequest, SwarmListRequest,
    SwarmListResponse, SwarmStartRequest,
};

pub use app_server::{
    AppServerClient, AppServerClientConfig, AppServerOwnership, DesktopStream,
    FilePreviewByteRange, FilePreviewResourceResponse, GatewayHealth, GatewayLoginClient,
    McpOAuthCallback,
};
pub use contract::{
    AutomationChangeStream, GatewayClient, MessageQueueChangeStream, TimelineEventStream,
    TimelineReaders, TimelineStreamSubscription,
};
pub use login::{now_ms, open_external_url};
pub use talos_agent_api::{
    ActiveTurnSnapshot, ActiveTurnState, AgentAssistantText, AgentAssistantTextPhase,
    AgentContextCompaction, AgentContextCompactionDelta, AgentEvent, AgentEventPayload,
    AgentExecutionSummary, AgentInterruptOutcome, AgentMediaSource, AgentMessage,
    AgentMessageBlock, AgentMessageBlockCompleted, AgentMessageBlockContent,
    AgentMessageBlockDelta, AgentMessageBlockDeltaContent, AgentMessageBlockStarted,
    AgentMessageBlockStatus, AgentMessageRole, AgentMessageStarted, AgentMessageStatus,
    AgentPendingInput, AgentReasoning, AgentRunFailure, AgentRunMetrics, AgentRunOutput,
    AgentRunResult, AgentStopReason, AgentSystemNotice, AgentToolCall, AgentToolCallArguments,
    AgentToolCallArgumentsDelta, AgentToolProgress, AgentToolResult, AgentTurnCompleted,
    AgentTurnFailed, AgentTurnStarted, AgentUserContent, AgentUserInput, InterruptTurnRequest,
    InterruptTurnResponse, RecoverTimelineResponse, SessionActiveTurnResponse,
    SessionActiveTurnStatus, SessionHistoryResponse, SessionHistoryTurn, SubmitTurnInput,
    SubmitTurnInputRequest, SubmitTurnInputResponse, SystemNoticeContent, TimelineActiveTurn,
    TimelineCursorStatus, TimelineEvent, TimelineEventPayload, TimelineReplay,
    TimelineSystemNotice, WithdrawTurnInputOutcome, WithdrawTurnInputRequest,
    WithdrawTurnInputResponse,
};
pub use talos_app_protocol::events::timeline_event_method;
pub use talos_app_protocol::requests::ServerCapabilities;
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
    AgentPath, AgentProviderKind, AgentRef, AgentSendRequest, AgentTreeNode, AgentTreeSnapshot,
    AgentTurnRef, ArtifactInfo, ArtifactListRequest, ArtifactListResponse, ArtifactMedia,
    ArtifactOccurrence, ArtifactOrigin, ArtifactProducer, ArtifactProjectState,
    ArtifactPublishRequest, ArtifactPublishResponse, ArtifactPublishStatus, ArtifactStatus,
    ArtifactTarget, AuthLogoutRequest, AuthLogoutResponse, AuthSessionClearRequest,
    AuthSessionClearResponse, AuthSessionReadRequest, AuthSessionReadResponse, AuthSessionSnapshot,
    AuthSessionUserSnapshot, CloudLoginCancelResponse, CollaborationToolResult,
    ConfigDeleteRequest, ConfigDeleteResponse, ConfigGetRequest, ConfigReloadRequest,
    ConfigReloadResponse, ConfigResponse, ConfigUpdateRequest, ConfigValue, ContextUsage,
    CustomProviderConfig, DocUpdateRequest, DynamicToolResult, EventUnsubscribeRequest,
    EventUnsubscribeResponse, ExpectedFileVersion, FileDeleteRequest, FileDeleteResponse, FileInfo,
    FileListRequest, FileListResponse, FileReadRequest, FileReadResponse, FileScope,
    FileUpdateRequest, FileUpdateResponse, FileUploadRequest, FileUploadResponse,
    FsDirectoryCreateRequest, FsDirectoryReadRequest, FsDirectoryReadResponse, GitBranchKind,
    GitBranchRef, GitCheckoutContext, GitCheckoutRequest, GitCheckoutResponse, GitCheckoutSource,
    GitWorktreeRequest, GitWorktreeResponse, LlmConfig, LlmProtocol, MemoryEntryListRequest,
    MemoryEntryListResponse, MemoryFileDetail, MemoryFileListRequest, MemoryFileListResponse,
    MemoryFileReadRequest, MemoryFileReadResponse, MemoryFileSummary, MemoryFileWriteRequest,
    MemoryFileWriteResponse, MemoryGetRequest, MemoryGetResponse, MemoryImportance, MemoryInfo,
    MemoryKind, MemorySearchHit, MemorySearchRequest, MemorySearchResponse, MemorySourceInfo,
    MessageQueue, MessageQueueAddRequest, MessageQueueChangedNotification,
    MessageQueueDeleteRequest, MessageQueueListRequest, MessageQueueReorderRequest,
    MessageQueueStartRequest, MessageQueueUpdateRequest, ModelCostConfig, ModelInfo,
    ModelInputKind, ModelListRequest, ModelListResponse, ModelReadiness, ModelRef, ModelSelection,
    ModelSelectionCapabilities, ModelSpeed, OptionalCurrentDirectoryPatch, PendingUserAction,
    ProfileDailyUsage, ProfileModelUsage, ProfileReadRequest, ProfileReadResponse,
    ProjectCreateRequest, ProjectCreateResponse, ProjectDeleteRequest, ProjectDeleteResponse,
    ProjectInfo, ProjectListRequest, ProjectListResponse, ProjectPatch, ProjectPatchRequest,
    ProjectPatchResponse, ProjectReadRequest, ProjectReadResponse, ProjectStatus,
    ProjectStatusState, ProjectUnavailableReason, ProviderConfig, ProviderKeyStatus,
    ProviderModelConfig, ProviderProtocolCapabilities, QuestionAnswer, QuestionOption,
    QuestionParams, QueuedMessage, ReasoningControl, ReasoningEffort, ReasoningReplay,
    RetryTurnRequest, SandboxApprovalDecision, SandboxApprovalParams, SandboxApprovalPresentation,
    SandboxApprovalReason, SendMessageResult, SessionActiveTurnRequest, SessionClearRequest,
    SessionClearResponse, SessionCloseRequest, SessionCloseResponse, SessionCompactRequest,
    SessionCompactResponse, SessionConf, SessionCountRequest, SessionCountResponse,
    SessionDeleteRequest, SessionDeleteResponse, SessionForkRequest, SessionGetRequest,
    SessionGetResponse, SessionHistoryInput, SessionHistoryRequest, SessionHistorySort,
    SessionInfo, SessionKind, SessionListEntry, SessionListRequest, SessionListResponse,
    SessionMessageAuthor, SessionPatchRequest, SessionRebuildViewRequest,
    SessionRebuildViewResponse, SessionSendInput, SessionSendRequest, SessionSendResponse,
    SessionUpdateResponse, SessionUsage, StartTurnRequest, StartTurnResponse, SubagentOutcome,
    SubagentRef, SubagentSnapshot, SubagentSpawnResult, SubagentUpdate, SubagentUpdateKind,
    SubscribeTimelineRequest, SubscribeTimelineResponse, TimelineUserActionEvent,
    TurnCommandStatus, UserActionParams, UserActionResponse, UserActionState, UserCurrentRequest,
    UserCurrentResponse, UserFormField, UserFormFieldKind, UserFormNumber, UserFormOption,
    UserFormParams, UserFormResponse, UserFormTextFormat, UserFormValue, UserPermissionMode,
    WorkspaceDocInfo, WorkspaceDocKind, WorkspaceDocListRequest, WorkspaceDocListResponse,
    WorkspaceDocReadRequest, WorkspaceDocReadResponse, WorkspaceDocSummary,
    WorkspaceDocWriteRequest, WorkspaceDocWriteResponse, WorkspaceInfoRequest,
    WorkspaceInfoResponse, WorktreeEntry,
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
    SetComputerStatusRequest, SkillPlugin, LOCAL_COMPUTER_ID,
};
pub use talos_types::{
    ExternalPermissionOption, ExternalPermissionOptionKind, ExternalPermissionParams,
    ExternalPermissionResponse, ExternalPermissionSubject,
};
pub use talos_types::{
    FilePreviewCloseRequest, FilePreviewCloseResponse, FilePreviewContent, FilePreviewDescriptor,
    FilePreviewDocument, FilePreviewDocumentUnavailable, FilePreviewMetadata,
    FilePreviewPrepareRequest, FilePreviewReadRequest, FilePreviewSource,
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
    BrowserControlState, BrowserDisplayCapability, BrowserInputMode, BrowserOperation,
    BrowserReadiness, BrowserRequest, BrowserSnapshot, BrowserTarget, DesktopOpenRequest,
    DesktopViewGrant,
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
