//! Select the Gateway default implementation for protocol methods.

talos_app_protocol::gateway_method_policy! {
    gateway_default, service;
    skip:
        Initialize, DesktopStreamOpen, DesktopStreamSend, DesktopStreamClose,
        DesktopWorkerIdentity, DesktopWorkerEnroll, ComputerLocal, EventUnsubscribe,
        ComputerReadManagedWorker, ComputerCreateManagedWorker, TrajectoryCapabilities,
        TurnStart, FileUpload, AuthLoginStart;
    trajectory: TrajectoryReadTurn, TrajectoryReadRequest, TrajectoryReadTool, TrajectoryReadPayload;
    file: FileList, FileRead, FileContent, FilePreviewRead, FileUpdate, FileDelete;
    preview: FilePreviewPrepare, FilePreviewClose;
    local:
        AutomationRead, AutomationCommandCatalog, AutomationResolveCommand, ComputerCreate,
        ComputerRename, ComputerDelete, ComputerSetStatus, ComputerRotateCredential,
        ComputerStartManagedWorker, ComputerStopManagedWorker, ComputerResetManagedWorker,
        ComputerDeleteManagedWorker, ProfileRead, SessionGet, SessionPatch, SessionDelete,
        SessionClose, SessionCompact, SessionClear, SessionFork, SessionSend, SessionRebuildView,
        SessionActiveTurn, ProjectCreate, ProjectList, ProjectRead, ProjectPatch, ProjectDelete,
        FsDirectoryRead, AuthLogout, AuthLoginStatus, AuthLoginCancel, AuthSessionRead,
        AuthSessionClear, UserCurrent;
}
