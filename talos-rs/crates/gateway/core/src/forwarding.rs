use talos_error::TalosResult;
use talos_service::Actor;
use talos_types::*;

use crate::Gateway;

talos_app_protocol::gateway_method_policy! {
    forward_policy, forward;
    custom:
        Initialize, DesktopStreamOpen, DesktopStreamSend, DesktopStreamClose,
        DesktopComputerIdentity, DesktopComputerEnroll, ComputerLocal, EventUnsubscribe,
        TrajectoryCapabilities,
        TurnStart, ArtifactPublish, FileUpload, AuthLoginStart,
        SwarmStart, SwarmList, SwarmGet, SwarmBoardList, SwarmDecide,
        AutomationRead, AutomationCommandCatalog, AutomationResolveCommand, ComputerCreate,
        ComputerRename, ComputerDelete, ComputerSetStatus, ComputerRotateCredential,
        ProfileRead, SessionGet, SessionPatch, SessionDelete,
        SessionClose, SessionCompact, SessionClear, SessionFork, SessionSend, SessionRebuildView,
        SessionActiveTurn, ProjectCreate, ProjectList, ProjectRead, ProjectPatch, ProjectDelete,
        FsDirectoryRead, AuthLogout, AuthLoginStatus, AuthLoginCancel, AuthSessionRead,
        AuthSessionClear, UserCurrent,
        FileList, FileRead, FileContent, FilePreviewRead, FileUpdate, FileDelete;
}

macro_rules! forward_method {
    (@policy custom $fn:ident $req:ty => $resp:ty) => {};
    (@policy forward $fn:ident $req:ty => $resp:ty) => {
        pub async fn $fn(&self, actor: &Actor, request: $req) -> TalosResult<$resp> {
            self.service.$fn(actor, request).await
        }
    };
}

macro_rules! forward_methods {
    ($(($v:ident,$w:literal,$fn:ident,$req:ty,$resp:ty,$attr:tt,$pd:ident,$tr:ident,$tgt:ident);)*) => {
        impl Gateway {
            $(
                forward_policy!($v, forward_method, $fn $req => $resp);
            )*
        }
    };
}

talos_app_protocol::gateway_api_manifest!(forward_methods);

impl Gateway {
    pub async fn trajectory_capabilities(
        &self,
        actor: &Actor,
    ) -> TalosResult<talos_agent_api::trajectory::TrajectoryCapabilitiesResponse> {
        self.service.trajectory_capabilities(actor).await
    }

    pub async fn complete_mcp_oauth_callback(
        &self,
        listener: Option<&talos_service::McpCallbackListener>,
        state: String,
        issuer: Option<String>,
        outcome: talos_service::McpOAuthCallbackOutcome,
    ) -> TalosResult<()> {
        self.service
            .complete_mcp_oauth_callback_on(listener, state, issuer, outcome)
            .await
    }

    /// Internal relay context; the HTTP transport supplies the trusted public origin.
    pub async fn start_mcp_authentication_with_origin(
        &self,
        actor: &Actor,
        request: McpAuthenticationStartRequest,
        callback_origin: Option<&str>,
        binding: Option<talos_service::McpCallbackBinding>,
    ) -> TalosResult<McpAuthenticationStartResponse> {
        self.service
            .start_mcp_authentication_with_origin(actor, request, callback_origin, binding)
            .await
    }

    pub async fn prepare_file_preview_scoped(
        &self,
        actor: &Actor,
        request: FilePreviewPrepareRequest,
        scope: Option<[u8; 32]>,
    ) -> TalosResult<FilePreviewDescriptor> {
        self.service
            .prepare_file_preview_scoped(actor, request, scope)
            .await
    }

    pub async fn close_file_preview_scoped(
        &self,
        actor: &Actor,
        request: FilePreviewCloseRequest,
        scope: Option<[u8; 32]>,
    ) -> TalosResult<FilePreviewCloseResponse> {
        self.service
            .close_file_preview_scoped(actor, request, scope)
            .await
    }

    /// Internal resource transport only. Bind the cache partition to the
    /// authorized grant, never a client header. This tuple is not a wire type.
    pub async fn file_preview_metadata_with_owner(
        &self,
        request: FilePreviewReadRequest,
        scope: Option<[u8; 32]>,
    ) -> TalosResult<(FilePreviewMetadata, String)> {
        self.service
            .file_preview_metadata_with_owner_scoped(request, scope)
            .await
    }

    /// Resource transports use only a scoped preview grant, never account credentials.
    pub async fn read_file_preview_capability(
        &self,
        request: FilePreviewReadRequest,
        scope: Option<[u8; 32]>,
    ) -> TalosResult<FilePreviewBytes> {
        self.service
            .read_file_preview_capability_scoped(request, scope)
            .await
    }
}
