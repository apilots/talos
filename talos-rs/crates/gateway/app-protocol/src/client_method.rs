use super::ClientRequestParams;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{fmt, str::FromStr};
use ts_rs::TS;

use crate::errors::AppServerErrorBody;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
pub enum ClientMethod {
    #[serde(rename = "automation/read")]
    AutomationRead,
    #[serde(rename = "automation/execute")]
    AutomationExecute,
    #[serde(rename = "automation/list")]
    AutomationList,
    #[serde(rename = "automation/commandCatalog")]
    AutomationCommandCatalog,
    #[serde(rename = "automation/resolveCommand")]
    AutomationResolveCommand,
    #[serde(rename = "builtinJob/list")]
    BuiltinJobList,
    #[serde(rename = "builtinJob/control")]
    BuiltinJobControl,

    #[serde(rename = "initialize")]
    Initialize,
    #[serde(rename = "desktop/streamOpen")]
    DesktopStreamOpen,
    #[serde(rename = "desktop/streamSend")]
    DesktopStreamSend,
    #[serde(rename = "desktop/streamClose")]
    DesktopStreamClose,
    #[serde(rename = "desktop/workerIdentity")]
    DesktopWorkerIdentity,
    #[serde(rename = "desktop/workerEnroll")]
    DesktopWorkerEnroll,
    #[serde(rename = "computer/local")]
    ComputerLocal,
    #[serde(rename = "computer/list")]
    ComputerList,
    #[serde(rename = "computer/read")]
    ComputerRead,
    #[serde(rename = "computer/create")]
    ComputerCreate,
    #[serde(rename = "computer/rename")]
    ComputerRename,
    #[serde(rename = "computer/delete")]
    ComputerDelete,
    #[serde(rename = "computer/setStatus")]
    ComputerSetStatus,
    #[serde(rename = "computer/rotateCredential")]
    ComputerRotateCredential,
    #[serde(rename = "computer/readManagedWorker")]
    ComputerReadManagedWorker,
    #[serde(rename = "computer/createManagedWorker")]
    ComputerCreateManagedWorker,
    #[serde(rename = "computer/startManagedWorker")]
    ComputerStartManagedWorker,
    #[serde(rename = "computer/stopManagedWorker")]
    ComputerStopManagedWorker,
    #[serde(rename = "computer/resetManagedWorker")]
    ComputerResetManagedWorker,
    #[serde(rename = "computer/deleteManagedWorker")]
    ComputerDeleteManagedWorker,
    #[serde(rename = "profile/read")]
    ProfileRead,
    #[serde(rename = "trajectory/capabilities")]
    TrajectoryCapabilities,
    #[serde(rename = "trajectory/readTurn")]
    TrajectoryReadTurn,
    #[serde(rename = "trajectory/readRequest")]
    TrajectoryReadRequest,
    #[serde(rename = "trajectory/readTool")]
    TrajectoryReadTool,
    #[serde(rename = "trajectory/readPayload")]
    TrajectoryReadPayload,
    #[serde(rename = "session/create")]
    SessionCreate,
    #[serde(rename = "session/list")]
    SessionList,
    #[serde(rename = "session/get")]
    SessionGet,
    #[serde(rename = "session/patch")]
    SessionPatch,
    #[serde(rename = "session/delete")]
    SessionDelete,
    #[serde(rename = "session/close")]
    SessionClose,
    #[serde(rename = "session/compact")]
    SessionCompact,
    #[serde(rename = "session/manageNative")]
    SessionManageNative,
    #[serde(rename = "session/activity")]
    SessionActivity,
    #[serde(rename = "session/cancelActivity")]
    SessionCancelActivity,
    #[serde(rename = "session/respondActivity")]
    SessionRespondActivity,
    #[serde(rename = "session/clear")]
    SessionClear,
    #[serde(rename = "session/rebuildView")]
    SessionRebuildView,
    #[serde(rename = "session/active_turn")]
    SessionActiveTurn,
    #[serde(rename = "session/history")]
    SessionHistory,
    #[serde(rename = "timeline/recover")]
    TimelineRecover,
    #[serde(rename = "project/create")]
    ProjectCreate,
    #[serde(rename = "project/list")]
    ProjectList,
    #[serde(rename = "project/read")]
    ProjectRead,
    #[serde(rename = "project/patch")]
    ProjectPatch,
    #[serde(rename = "project/delete")]
    ProjectDelete,
    #[serde(rename = "git/checkout/read")]
    GitCheckoutRead,
    #[serde(rename = "fs/directory/read")]
    FsDirectoryRead,
    #[serde(rename = "fs/directory/create")]
    FsDirectoryCreate,
    #[serde(rename = "turn/start")]
    TurnStart,
    #[serde(rename = "turn/interrupt")]
    TurnInterrupt,
    #[serde(rename = "turn/input")]
    TurnInput,
    #[serde(rename = "turn/retry")]
    TurnRetry,
    #[serde(rename = "messageQueue/add")]
    MessageQueueAdd,
    #[serde(rename = "messageQueue/list")]
    MessageQueueList,
    #[serde(rename = "messageQueue/update")]
    MessageQueueUpdate,
    #[serde(rename = "messageQueue/delete")]
    MessageQueueDelete,
    #[serde(rename = "messageQueue/reorder")]
    MessageQueueReorder,
    #[serde(rename = "messageQueue/start")]
    MessageQueueStart,
    #[serde(rename = "event/subscribe")]
    EventSubscribe,
    #[serde(rename = "event/unsubscribe")]
    EventUnsubscribe,
    #[serde(rename = "model/list")]
    ModelList,
    #[serde(rename = "config/get")]
    ConfigGet,
    #[serde(rename = "config/update")]
    ConfigUpdate,
    #[serde(rename = "config/delete")]
    ConfigDelete,
    #[serde(rename = "config/reload")]
    ConfigReload,
    #[serde(rename = "file/upload")]
    FileUpload,
    #[serde(rename = "file/list")]
    FileList,
    #[serde(rename = "file/read")]
    FileRead,
    #[serde(rename = "file/content")]
    FileContent,
    #[serde(rename = "file/preview/prepare")]
    FilePreviewPrepare,
    #[serde(rename = "file/preview/read")]
    FilePreviewRead,
    #[serde(rename = "file/preview/close")]
    FilePreviewClose,

    #[serde(rename = "file/update")]
    FileUpdate,
    #[serde(rename = "file/delete")]
    FileDelete,
    #[serde(rename = "memory/file/list")]
    MemoryFileList,
    #[serde(rename = "memory/file/read")]
    MemoryFileRead,
    #[serde(rename = "memory/file/write")]
    MemoryFileWrite,
    #[serde(rename = "workspace/info")]
    WorkspaceInfo,
    #[serde(rename = "workspace/doc/list")]
    WorkspaceDocList,
    #[serde(rename = "workspace/doc/read")]
    WorkspaceDocRead,
    #[serde(rename = "workspace/doc/write")]
    WorkspaceDocWrite,
    #[serde(rename = "skills/list")]
    SkillsList,
    #[serde(rename = "skills/refresh")]
    SkillsRefresh,
    #[serde(rename = "skills/suggest")]
    SkillsSuggest,
    #[serde(rename = "skills/read")]
    SkillsRead,
    #[serde(rename = "skills/resolve")]
    SkillsResolve,
    #[serde(rename = "plugin/source/list")]
    PluginSourceList,
    #[serde(rename = "plugin/source/add")]
    PluginSourceAdd,
    #[serde(rename = "plugin/source/refresh")]
    PluginSourceRefresh,
    #[serde(rename = "plugin/source/remove")]
    PluginSourceRemove,
    #[serde(rename = "plugin/search")]
    PluginSearch,
    #[serde(rename = "browser/operate")]
    Browser,
    #[serde(rename = "desktop/open")]
    DesktopOpen,
    #[serde(rename = "mcp/server/list")]
    McpServerList,
    #[serde(rename = "mcp/server/credentials/update")]
    McpCredentialsUpdate,
    #[serde(rename = "mcp/server/auth/start")]
    McpAuthenticationStart,
    #[serde(rename = "mcp/server/auth/read")]
    McpAuthenticationRead,
    #[serde(rename = "mcp/server/import")]
    McpServerImport,
    #[serde(rename = "plugin/list")]
    PluginList,
    #[serde(rename = "plugin/read")]
    PluginRead,
    #[serde(rename = "plugin/install")]
    PluginInstall,
    #[serde(rename = "plugin/update")]
    PluginUpdate,
    #[serde(rename = "plugin/uninstall")]
    PluginUninstall,
    #[serde(rename = "plugin/enable")]
    PluginEnable,
    #[serde(rename = "plugin/disable")]
    PluginDisable,
    #[serde(rename = "auth/logout")]
    AuthLogout,
    #[serde(rename = "auth/login/start")]
    AuthLoginStart,
    #[serde(rename = "auth/login/status")]
    AuthLoginStatus,
    #[serde(rename = "auth/login/cancel")]
    AuthLoginCancel,
    #[serde(rename = "auth/session/read")]
    AuthSessionRead,
    #[serde(rename = "auth/session/clear")]
    AuthSessionClear,
    #[serde(rename = "user/current")]
    UserCurrent,
    #[serde(rename = "memory/search")]
    MemorySearch,
    #[serde(rename = "memory/get")]
    MemoryGet,
}

impl ClientMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AutomationRead => "automation/read",
            Self::AutomationExecute => "automation/execute",
            Self::AutomationList => "automation/list",
            Self::AutomationCommandCatalog => "automation/commandCatalog",
            Self::AutomationResolveCommand => "automation/resolveCommand",
            Self::BuiltinJobList => "builtinJob/list",
            Self::BuiltinJobControl => "builtinJob/control",

            Self::Initialize => "initialize",
            Self::DesktopStreamOpen => "desktop/streamOpen",
            Self::DesktopStreamSend => "desktop/streamSend",
            Self::DesktopStreamClose => "desktop/streamClose",
            Self::DesktopWorkerIdentity => "desktop/workerIdentity",
            Self::DesktopWorkerEnroll => "desktop/workerEnroll",
            Self::ComputerLocal => "computer/local",
            Self::ComputerList => "computer/list",
            Self::ComputerRead => "computer/read",
            Self::ComputerCreate => "computer/create",
            Self::ComputerRename => "computer/rename",
            Self::ComputerDelete => "computer/delete",
            Self::ComputerSetStatus => "computer/setStatus",
            Self::ComputerRotateCredential => "computer/rotateCredential",
            Self::ComputerReadManagedWorker => "computer/readManagedWorker",
            Self::ComputerCreateManagedWorker => "computer/createManagedWorker",
            Self::ComputerStartManagedWorker => "computer/startManagedWorker",
            Self::ComputerStopManagedWorker => "computer/stopManagedWorker",
            Self::ComputerResetManagedWorker => "computer/resetManagedWorker",
            Self::ComputerDeleteManagedWorker => "computer/deleteManagedWorker",
            Self::ProfileRead => "profile/read",
            Self::TrajectoryCapabilities => "trajectory/capabilities",
            Self::TrajectoryReadTurn => "trajectory/readTurn",
            Self::TrajectoryReadRequest => "trajectory/readRequest",
            Self::TrajectoryReadTool => "trajectory/readTool",
            Self::TrajectoryReadPayload => "trajectory/readPayload",
            Self::SessionCreate => "session/create",
            Self::SessionList => "session/list",
            Self::SessionGet => "session/get",
            Self::SessionPatch => "session/patch",
            Self::SessionDelete => "session/delete",
            Self::SessionClose => "session/close",
            Self::SessionCompact => "session/compact",
            Self::SessionManageNative => "session/manageNative",
            Self::SessionActivity => "session/activity",
            Self::SessionCancelActivity => "session/cancelActivity",
            Self::SessionRespondActivity => "session/respondActivity",
            Self::SessionClear => "session/clear",
            Self::SessionRebuildView => "session/rebuildView",
            Self::SessionActiveTurn => "session/active_turn",
            Self::SessionHistory => "session/history",
            Self::TimelineRecover => "timeline/recover",
            Self::ProjectCreate => "project/create",
            Self::ProjectList => "project/list",
            Self::ProjectRead => "project/read",
            Self::ProjectPatch => "project/patch",
            Self::ProjectDelete => "project/delete",
            Self::GitCheckoutRead => "git/checkout/read",
            Self::FsDirectoryRead => "fs/directory/read",
            Self::FsDirectoryCreate => "fs/directory/create",
            Self::TurnStart => "turn/start",
            Self::TurnInterrupt => "turn/interrupt",
            Self::TurnInput => "turn/input",
            Self::TurnRetry => "turn/retry",
            Self::MessageQueueAdd => "messageQueue/add",
            Self::MessageQueueList => "messageQueue/list",
            Self::MessageQueueUpdate => "messageQueue/update",
            Self::MessageQueueDelete => "messageQueue/delete",
            Self::MessageQueueReorder => "messageQueue/reorder",
            Self::MessageQueueStart => "messageQueue/start",
            Self::EventSubscribe => "event/subscribe",
            Self::EventUnsubscribe => "event/unsubscribe",
            Self::ModelList => "model/list",
            Self::ConfigGet => "config/get",
            Self::ConfigUpdate => "config/update",
            Self::ConfigDelete => "config/delete",
            Self::ConfigReload => "config/reload",
            Self::FileUpload => "file/upload",
            Self::FileList => "file/list",
            Self::FileRead => "file/read",
            Self::FileContent => "file/content",
            Self::FilePreviewPrepare => "file/preview/prepare",
            Self::FilePreviewRead => "file/preview/read",
            Self::FilePreviewClose => "file/preview/close",

            Self::FileUpdate => "file/update",
            Self::FileDelete => "file/delete",
            Self::MemoryFileList => "memory/file/list",
            Self::MemoryFileRead => "memory/file/read",
            Self::MemoryFileWrite => "memory/file/write",
            Self::WorkspaceInfo => "workspace/info",
            Self::WorkspaceDocList => "workspace/doc/list",
            Self::WorkspaceDocRead => "workspace/doc/read",
            Self::WorkspaceDocWrite => "workspace/doc/write",
            Self::SkillsList => "skills/list",
            Self::SkillsRefresh => "skills/refresh",
            Self::SkillsSuggest => "skills/suggest",
            Self::SkillsRead => "skills/read",
            Self::SkillsResolve => "skills/resolve",
            Self::PluginSourceList => "plugin/source/list",
            Self::PluginSourceAdd => "plugin/source/add",
            Self::PluginSourceRefresh => "plugin/source/refresh",
            Self::PluginSourceRemove => "plugin/source/remove",
            Self::PluginSearch => "plugin/search",
            Self::DesktopOpen => "desktop/open",
            Self::Browser => "browser/operate",
            Self::McpServerList => "mcp/server/list",
            Self::McpCredentialsUpdate => "mcp/server/credentials/update",
            Self::McpAuthenticationStart => "mcp/server/auth/start",
            Self::McpAuthenticationRead => "mcp/server/auth/read",
            Self::McpServerImport => "mcp/server/import",
            Self::PluginList => "plugin/list",
            Self::PluginRead => "plugin/read",
            Self::PluginInstall => "plugin/install",
            Self::PluginUpdate => "plugin/update",
            Self::PluginUninstall => "plugin/uninstall",
            Self::PluginEnable => "plugin/enable",
            Self::PluginDisable => "plugin/disable",
            Self::AuthLogout => "auth/logout",
            Self::AuthLoginStart => "auth/login/start",
            Self::AuthLoginStatus => "auth/login/status",
            Self::AuthLoginCancel => "auth/login/cancel",
            Self::AuthSessionRead => "auth/session/read",
            Self::AuthSessionClear => "auth/session/clear",
            Self::UserCurrent => "user/current",
            Self::MemorySearch => "memory/search",
            Self::MemoryGet => "memory/get",
        }
    }
}

impl fmt::Display for ClientMethod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ClientMethod {
    type Err = AppServerErrorBody;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "automation/read" => Ok(Self::AutomationRead),
            "automation/execute" => Ok(Self::AutomationExecute),
            "automation/list" => Ok(Self::AutomationList),
            "automation/commandCatalog" => Ok(Self::AutomationCommandCatalog),
            "automation/resolveCommand" => Ok(Self::AutomationResolveCommand),
            "builtinJob/list" => Ok(Self::BuiltinJobList),
            "builtinJob/control" => Ok(Self::BuiltinJobControl),

            "initialize" => Ok(Self::Initialize),
            "desktop/streamOpen" => Ok(Self::DesktopStreamOpen),
            "desktop/streamSend" => Ok(Self::DesktopStreamSend),
            "desktop/streamClose" => Ok(Self::DesktopStreamClose),
            "desktop/workerIdentity" => Ok(Self::DesktopWorkerIdentity),
            "desktop/workerEnroll" => Ok(Self::DesktopWorkerEnroll),
            "computer/local" => Ok(Self::ComputerLocal),
            "computer/list" => Ok(Self::ComputerList),
            "computer/read" => Ok(Self::ComputerRead),
            "computer/create" => Ok(Self::ComputerCreate),
            "computer/rename" => Ok(Self::ComputerRename),
            "computer/delete" => Ok(Self::ComputerDelete),
            "computer/setStatus" => Ok(Self::ComputerSetStatus),
            "computer/rotateCredential" => Ok(Self::ComputerRotateCredential),
            "computer/readManagedWorker" => Ok(Self::ComputerReadManagedWorker),
            "computer/createManagedWorker" => Ok(Self::ComputerCreateManagedWorker),
            "computer/startManagedWorker" => Ok(Self::ComputerStartManagedWorker),
            "computer/stopManagedWorker" => Ok(Self::ComputerStopManagedWorker),
            "computer/resetManagedWorker" => Ok(Self::ComputerResetManagedWorker),
            "computer/deleteManagedWorker" => Ok(Self::ComputerDeleteManagedWorker),
            "profile/read" => Ok(Self::ProfileRead),
            "trajectory/capabilities" => Ok(Self::TrajectoryCapabilities),
            "trajectory/readTurn" => Ok(Self::TrajectoryReadTurn),
            "trajectory/readRequest" => Ok(Self::TrajectoryReadRequest),
            "trajectory/readTool" => Ok(Self::TrajectoryReadTool),
            "trajectory/readPayload" => Ok(Self::TrajectoryReadPayload),
            "session/create" => Ok(Self::SessionCreate),
            "session/list" => Ok(Self::SessionList),
            "session/get" => Ok(Self::SessionGet),
            "session/patch" => Ok(Self::SessionPatch),
            "session/delete" => Ok(Self::SessionDelete),
            "session/close" => Ok(Self::SessionClose),
            "session/compact" => Ok(Self::SessionCompact),
            "session/manageNative" => Ok(Self::SessionManageNative),
            "session/activity" => Ok(Self::SessionActivity),
            "session/cancelActivity" => Ok(Self::SessionCancelActivity),
            "session/respondActivity" => Ok(Self::SessionRespondActivity),
            "session/clear" => Ok(Self::SessionClear),
            "session/rebuildView" => Ok(Self::SessionRebuildView),
            "session/active_turn" => Ok(Self::SessionActiveTurn),
            "session/history" => Ok(Self::SessionHistory),
            "timeline/recover" => Ok(Self::TimelineRecover),
            "project/create" => Ok(Self::ProjectCreate),
            "project/list" => Ok(Self::ProjectList),
            "project/read" => Ok(Self::ProjectRead),
            "project/patch" => Ok(Self::ProjectPatch),
            "project/delete" => Ok(Self::ProjectDelete),
            "git/checkout/read" => Ok(Self::GitCheckoutRead),
            "fs/directory/read" => Ok(Self::FsDirectoryRead),
            "fs/directory/create" => Ok(Self::FsDirectoryCreate),
            "turn/start" => Ok(Self::TurnStart),
            "turn/interrupt" => Ok(Self::TurnInterrupt),
            "turn/input" => Ok(Self::TurnInput),
            "turn/retry" => Ok(Self::TurnRetry),
            "messageQueue/add" => Ok(Self::MessageQueueAdd),
            "messageQueue/list" => Ok(Self::MessageQueueList),
            "messageQueue/update" => Ok(Self::MessageQueueUpdate),
            "messageQueue/delete" => Ok(Self::MessageQueueDelete),
            "messageQueue/reorder" => Ok(Self::MessageQueueReorder),
            "messageQueue/start" => Ok(Self::MessageQueueStart),
            "event/subscribe" => Ok(Self::EventSubscribe),
            "event/unsubscribe" => Ok(Self::EventUnsubscribe),
            "model/list" => Ok(Self::ModelList),
            "config/get" => Ok(Self::ConfigGet),
            "config/update" => Ok(Self::ConfigUpdate),
            "config/delete" => Ok(Self::ConfigDelete),
            "config/reload" => Ok(Self::ConfigReload),
            "file/upload" => Ok(Self::FileUpload),
            "file/list" => Ok(Self::FileList),
            "file/read" => Ok(Self::FileRead),
            "file/content" => Ok(Self::FileContent),
            "file/preview/prepare" => Ok(Self::FilePreviewPrepare),
            "file/preview/read" => Ok(Self::FilePreviewRead),
            "file/preview/close" => Ok(Self::FilePreviewClose),

            "file/update" => Ok(Self::FileUpdate),
            "file/delete" => Ok(Self::FileDelete),
            "memory/file/list" => Ok(Self::MemoryFileList),
            "memory/file/read" => Ok(Self::MemoryFileRead),
            "memory/file/write" => Ok(Self::MemoryFileWrite),
            "workspace/info" => Ok(Self::WorkspaceInfo),
            "workspace/doc/list" => Ok(Self::WorkspaceDocList),
            "workspace/doc/read" => Ok(Self::WorkspaceDocRead),
            "workspace/doc/write" => Ok(Self::WorkspaceDocWrite),
            "skills/list" => Ok(Self::SkillsList),
            "skills/refresh" => Ok(Self::SkillsRefresh),
            "skills/suggest" => Ok(Self::SkillsSuggest),
            "skills/read" => Ok(Self::SkillsRead),
            "skills/resolve" => Ok(Self::SkillsResolve),
            "plugin/source/list" => Ok(Self::PluginSourceList),
            "plugin/source/add" => Ok(Self::PluginSourceAdd),
            "plugin/source/refresh" => Ok(Self::PluginSourceRefresh),
            "plugin/source/remove" => Ok(Self::PluginSourceRemove),
            "plugin/search" => Ok(Self::PluginSearch),
            "desktop/open" => Ok(Self::DesktopOpen),
            "browser/operate" => Ok(Self::Browser),
            "mcp/server/list" => Ok(Self::McpServerList),
            "mcp/server/credentials/update" => Ok(Self::McpCredentialsUpdate),
            "mcp/server/auth/start" => Ok(Self::McpAuthenticationStart),
            "mcp/server/auth/read" => Ok(Self::McpAuthenticationRead),
            "mcp/server/import" => Ok(Self::McpServerImport),
            "plugin/list" => Ok(Self::PluginList),
            "plugin/read" => Ok(Self::PluginRead),
            "plugin/install" => Ok(Self::PluginInstall),
            "plugin/update" => Ok(Self::PluginUpdate),
            "plugin/uninstall" => Ok(Self::PluginUninstall),
            "plugin/enable" => Ok(Self::PluginEnable),
            "plugin/disable" => Ok(Self::PluginDisable),
            "auth/logout" => Ok(Self::AuthLogout),
            "auth/login/start" => Ok(Self::AuthLoginStart),
            "auth/login/status" => Ok(Self::AuthLoginStatus),
            "auth/login/cancel" => Ok(Self::AuthLoginCancel),
            "auth/session/read" => Ok(Self::AuthSessionRead),
            "auth/session/clear" => Ok(Self::AuthSessionClear),
            "user/current" => Ok(Self::UserCurrent),
            "memory/search" => Ok(Self::MemorySearch),
            "memory/get" => Ok(Self::MemoryGet),
            _ => Err(AppServerErrorBody::method_not_found(value)),
        }
    }
}

impl ClientRequestParams {
    /// Preserve the single typed method contract across product transports.
    pub fn method(&self) -> ClientMethod {
        match self {
            Self::AutomationRead(..) => ClientMethod::AutomationRead,
            Self::AutomationExecute(..) => ClientMethod::AutomationExecute,
            Self::AutomationList(..) => ClientMethod::AutomationList,
            Self::AutomationCommandCatalog(..) => ClientMethod::AutomationCommandCatalog,
            Self::AutomationResolveCommand(..) => ClientMethod::AutomationResolveCommand,
            Self::BuiltinJobList(..) => ClientMethod::BuiltinJobList,
            Self::BuiltinJobControl(..) => ClientMethod::BuiltinJobControl,
            Self::Initialize(..) => ClientMethod::Initialize,
            Self::DesktopStreamOpen(..) => ClientMethod::DesktopStreamOpen,
            Self::DesktopStreamSend(..) => ClientMethod::DesktopStreamSend,
            Self::DesktopStreamClose(..) => ClientMethod::DesktopStreamClose,
            Self::DesktopWorkerIdentity(..) => ClientMethod::DesktopWorkerIdentity,
            Self::DesktopWorkerEnroll(..) => ClientMethod::DesktopWorkerEnroll,
            Self::ComputerLocal(..) => ClientMethod::ComputerLocal,
            Self::ComputerList(..) => ClientMethod::ComputerList,
            Self::ComputerRead(..) => ClientMethod::ComputerRead,
            Self::ComputerCreate(..) => ClientMethod::ComputerCreate,
            Self::ComputerRename(..) => ClientMethod::ComputerRename,
            Self::ComputerDelete(..) => ClientMethod::ComputerDelete,
            Self::ComputerSetStatus(..) => ClientMethod::ComputerSetStatus,
            Self::ComputerRotateCredential(..) => ClientMethod::ComputerRotateCredential,
            Self::ComputerReadManagedWorker(..) => ClientMethod::ComputerReadManagedWorker,
            Self::ComputerCreateManagedWorker(..) => ClientMethod::ComputerCreateManagedWorker,
            Self::ComputerStartManagedWorker(..) => ClientMethod::ComputerStartManagedWorker,
            Self::ComputerStopManagedWorker(..) => ClientMethod::ComputerStopManagedWorker,
            Self::ComputerResetManagedWorker(..) => ClientMethod::ComputerResetManagedWorker,
            Self::ComputerDeleteManagedWorker(..) => ClientMethod::ComputerDeleteManagedWorker,
            Self::ProfileRead(..) => ClientMethod::ProfileRead,
            Self::TrajectoryCapabilities(..) => ClientMethod::TrajectoryCapabilities,
            Self::TrajectoryReadTurn(..) => ClientMethod::TrajectoryReadTurn,
            Self::TrajectoryReadRequest(..) => ClientMethod::TrajectoryReadRequest,
            Self::TrajectoryReadTool(..) => ClientMethod::TrajectoryReadTool,
            Self::TrajectoryReadPayload(..) => ClientMethod::TrajectoryReadPayload,
            Self::SessionCreate(..) => ClientMethod::SessionCreate,
            Self::SessionList(..) => ClientMethod::SessionList,
            Self::SessionRespondActivity(..) => ClientMethod::SessionRespondActivity,
            Self::SessionManageNative(..) => ClientMethod::SessionManageNative,
            Self::SessionActivity(..) => ClientMethod::SessionActivity,
            Self::SessionCancelActivity(..) => ClientMethod::SessionCancelActivity,
            Self::SessionGet(..) => ClientMethod::SessionGet,
            Self::SessionPatch(..) => ClientMethod::SessionPatch,
            Self::SessionDelete(..) => ClientMethod::SessionDelete,
            Self::SessionClose(..) => ClientMethod::SessionClose,
            Self::SessionCompact(..) => ClientMethod::SessionCompact,
            Self::SessionClear(..) => ClientMethod::SessionClear,
            Self::SessionRebuildView(..) => ClientMethod::SessionRebuildView,
            Self::SessionActiveTurn(..) => ClientMethod::SessionActiveTurn,
            Self::SessionHistory(..) => ClientMethod::SessionHistory,
            Self::TimelineRecover(..) => ClientMethod::TimelineRecover,
            Self::ProjectCreate(..) => ClientMethod::ProjectCreate,
            Self::ProjectList(..) => ClientMethod::ProjectList,
            Self::ProjectRead(..) => ClientMethod::ProjectRead,
            Self::ProjectPatch(..) => ClientMethod::ProjectPatch,
            Self::ProjectDelete(..) => ClientMethod::ProjectDelete,
            Self::GitCheckoutRead(..) => ClientMethod::GitCheckoutRead,
            Self::FsDirectoryRead(..) => ClientMethod::FsDirectoryRead,
            Self::FsDirectoryCreate(..) => ClientMethod::FsDirectoryCreate,
            Self::TurnStart(..) => ClientMethod::TurnStart,
            Self::TurnInterrupt(..) => ClientMethod::TurnInterrupt,
            Self::TurnInput(..) => ClientMethod::TurnInput,
            Self::TurnRetry(..) => ClientMethod::TurnRetry,
            Self::MessageQueueAdd(..) => ClientMethod::MessageQueueAdd,
            Self::MessageQueueList(..) => ClientMethod::MessageQueueList,
            Self::MessageQueueUpdate(..) => ClientMethod::MessageQueueUpdate,
            Self::MessageQueueDelete(..) => ClientMethod::MessageQueueDelete,
            Self::MessageQueueReorder(..) => ClientMethod::MessageQueueReorder,
            Self::MessageQueueStart(..) => ClientMethod::MessageQueueStart,
            Self::EventSubscribe(..) => ClientMethod::EventSubscribe,
            Self::EventUnsubscribe(..) => ClientMethod::EventUnsubscribe,
            Self::ModelList(..) => ClientMethod::ModelList,
            Self::ConfigGet(..) => ClientMethod::ConfigGet,
            Self::ConfigUpdate(..) => ClientMethod::ConfigUpdate,
            Self::ConfigDelete(..) => ClientMethod::ConfigDelete,
            Self::ConfigReload(..) => ClientMethod::ConfigReload,
            Self::FileUpload(..) => ClientMethod::FileUpload,
            Self::FileList(..) => ClientMethod::FileList,
            Self::FileRead(..) => ClientMethod::FileRead,
            Self::FileContent(..) => ClientMethod::FileContent,
            Self::FilePreviewPrepare(..) => ClientMethod::FilePreviewPrepare,
            Self::FilePreviewRead(..) => ClientMethod::FilePreviewRead,
            Self::FilePreviewClose(..) => ClientMethod::FilePreviewClose,
            Self::FileUpdate(..) => ClientMethod::FileUpdate,
            Self::FileDelete(..) => ClientMethod::FileDelete,
            Self::MemoryFileList(..) => ClientMethod::MemoryFileList,
            Self::MemoryFileRead(..) => ClientMethod::MemoryFileRead,
            Self::MemoryFileWrite(..) => ClientMethod::MemoryFileWrite,
            Self::WorkspaceInfo(..) => ClientMethod::WorkspaceInfo,
            Self::WorkspaceDocList(..) => ClientMethod::WorkspaceDocList,
            Self::WorkspaceDocRead(..) => ClientMethod::WorkspaceDocRead,
            Self::WorkspaceDocWrite(..) => ClientMethod::WorkspaceDocWrite,
            Self::SkillsList(..) => ClientMethod::SkillsList,
            Self::SkillsRefresh(..) => ClientMethod::SkillsRefresh,
            Self::SkillsSuggest(..) => ClientMethod::SkillsSuggest,
            Self::SkillsRead(..) => ClientMethod::SkillsRead,
            Self::SkillsResolve(..) => ClientMethod::SkillsResolve,
            Self::PluginSourceList(..) => ClientMethod::PluginSourceList,
            Self::PluginSourceAdd(..) => ClientMethod::PluginSourceAdd,
            Self::PluginSourceRefresh(..) => ClientMethod::PluginSourceRefresh,
            Self::PluginSourceRemove(..) => ClientMethod::PluginSourceRemove,
            Self::PluginSearch(..) => ClientMethod::PluginSearch,
            Self::Browser(..) => ClientMethod::Browser,
            Self::DesktopOpen(..) => ClientMethod::DesktopOpen,
            Self::McpServerList(..) => ClientMethod::McpServerList,
            Self::McpCredentialsUpdate(..) => ClientMethod::McpCredentialsUpdate,
            Self::McpAuthenticationStart(..) => ClientMethod::McpAuthenticationStart,
            Self::McpAuthenticationRead(..) => ClientMethod::McpAuthenticationRead,
            Self::McpServerImport(..) => ClientMethod::McpServerImport,
            Self::PluginList(..) => ClientMethod::PluginList,
            Self::PluginRead(..) => ClientMethod::PluginRead,
            Self::PluginInstall(..) => ClientMethod::PluginInstall,
            Self::PluginUpdate(..) => ClientMethod::PluginUpdate,
            Self::PluginUninstall(..) => ClientMethod::PluginUninstall,
            Self::PluginEnable(..) => ClientMethod::PluginEnable,
            Self::PluginDisable(..) => ClientMethod::PluginDisable,
            Self::AuthLogout(..) => ClientMethod::AuthLogout,
            Self::AuthLoginStart(..) => ClientMethod::AuthLoginStart,
            Self::AuthLoginStatus(..) => ClientMethod::AuthLoginStatus,
            Self::AuthLoginCancel(..) => ClientMethod::AuthLoginCancel,
            Self::AuthSessionRead(..) => ClientMethod::AuthSessionRead,
            Self::AuthSessionClear(..) => ClientMethod::AuthSessionClear,
            Self::UserCurrent(..) => ClientMethod::UserCurrent,
            Self::MemorySearch(..) => ClientMethod::MemorySearch,
            Self::MemoryGet(..) => ClientMethod::MemoryGet,
        }
    }
}
