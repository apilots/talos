//! Select the Gateway default implementation for protocol methods.

talos_app_protocol::gateway_method_policy! {
    gateway_default, service;
    skip:
        Initialize, DesktopStreamOpen, DesktopStreamSend, DesktopStreamClose,
        DesktopComputerIdentity, DesktopComputerEnroll, ComputerLocal, EventUnsubscribe,
        TrajectoryCapabilities,
        TurnStart, FileUpload, AuthLoginStart;
    trajectory: TrajectoryReadTurn, TrajectoryReadRequest, TrajectoryReadTool, TrajectoryReadPayload;
    file: FileList, FileRead, FileContent, FilePreviewRead, FileUpdate, FileDelete;
    preview: FilePreviewPrepare, FilePreviewClose;
    local:
        AutomationRead, AutomationCommandCatalog, AutomationResolveCommand, ComputerCreate,
        ComputerRename, ComputerDelete, ComputerSetStatus, ComputerRotateCredential,
        ProfileRead, SessionGet, SessionPatch, SessionDelete,
        SessionClose, SessionCompact, SessionClear, SessionFork, SessionSend, SessionRebuildView,
        SessionActiveTurn, ProjectCreate, ProjectList, ProjectRead, ProjectPatch, ProjectDelete,
        FsDirectoryRead, AuthLogout, AuthLoginStatus, AuthLoginCancel, AuthSessionRead,
        AuthSessionClear, UserCurrent;
}
