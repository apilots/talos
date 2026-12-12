use async_trait::async_trait;
use talos_auth::CloudLoginPersistence;
use talos_error::{TalosError, TalosResult};
use talos_service::{Actor, FileByteStream};
use talos_types::{FileUploadRequest, FileUploadResponse, StartTurnRequest, StartTurnResponse};

macro_rules! define_gateway_trait {
    (@accum [$($items:tt)*]) => {
        #[async_trait]
        pub trait Gateway: Send + Sync {
            $($items)*

            async fn read_managed_worker(
                &self,
                actor: &Actor,
            ) -> TalosResult<talos_types::ManagedWorkerResponse>;

            async fn create_managed_worker(
                &self,
                actor: &Actor,
            ) -> TalosResult<talos_types::ManagedWorkerResponse>;

            async fn start_turn(
                &self,
                actor: &Actor,
                source: talos_types::talos::SessionSource,
                request: StartTurnRequest,
                idempotency_key: Option<String>,
            ) -> TalosResult<StartTurnResponse>;

            async fn trajectory_capabilities(
                &self,
                _actor: &Actor,
            ) -> TalosResult<talos_agent_api::trajectory::TrajectoryCapabilitiesResponse> {
                Ok(talos_agent_api::trajectory::TrajectoryCapabilitiesResponse { supported: false })
            }

            /// Internal relay context; the HTTP transport supplies the trusted public origin.
            async fn start_mcp_authentication_with_origin(
                &self,
                actor: &Actor,
                request: talos_types::McpAuthenticationStartRequest,
                callback_origin: Option<&str>,
            ) -> TalosResult<talos_types::McpAuthenticationStartResponse> {
                if callback_origin.is_some() {
                    return Err(TalosError::new(
                        talos_error::ErrorCode::ServiceUnavailable,
                        "MCP product callback routing is unavailable.",
                    ));
                }
                self.start_mcp_authentication(actor, request).await
            }

            /// Streams one authenticated upload into the shared file lifecycle service.
            async fn upload_file(
                &self,
                _actor: &Actor,
                _request: FileUploadRequest,
                _body: FileByteStream,
            ) -> TalosResult<FileUploadResponse> {
                Err(file_gateway_unavailable())
            }

            /// Resource transports use only a scoped preview grant, never account credentials.
            async fn read_file_preview_capability(
                &self,
                _request: talos_types::FilePreviewReadRequest,
            ) -> TalosResult<talos_types::FilePreviewBytes> {
                Err(file_gateway_unavailable())
            }

            async fn start_cloud_login(
                &self,
                actor: &Actor,
                request: talos_auth::CloudLoginStartRequest,
                persistence: CloudLoginPersistence,
            ) -> TalosResult<talos_auth::CloudLoginStartResponse>;

            async fn start(&self) -> TalosResult<()>;
        }
    };
    (@policy skip [$($items:tt)*] $fn:ident $req:ty => $resp:ty; $($rest:tt)*) => {
        define_gateway_trait!(@accum [$($items)*] $($rest)*);
    };
    (@policy trajectory $($row:tt)*) => {
        define_gateway_trait!(@optional trajectory_unavailable $($row)*);
    };
    (@policy file $($row:tt)*) => {
        define_gateway_trait!(@optional file_gateway_unavailable $($row)*);
    };
    (@policy preview $($row:tt)*) => {
        define_gateway_trait!(@optional file_gateway_unavailable $($row)*);
    };
    (@optional $unavailable:ident [$($items:tt)*] $fn:ident $req:ty => $resp:ty; $($rest:tt)*) => {
        define_gateway_trait!(@accum [
            $($items)*
            async fn $fn(&self, _actor: &Actor, _request: $req) -> TalosResult<$resp> {
                Err($unavailable())
            }
        ] $($rest)*);
    };
    (@policy $owner:ident [$($items:tt)*] $fn:ident $req:ty => $resp:ty; $($rest:tt)*) => {
        define_gateway_trait!(@accum [
            $($items)*
            async fn $fn(&self, actor: &Actor, request: $req) -> TalosResult<$resp>;
        ] $($rest)*);
    };
    (@accum [$($items:tt)*] $variant:ident $fn:ident $req:ty => $resp:ty; $($rest:tt)*) => {
        gateway_default!($variant, define_gateway_trait, [$($items)*] $fn $req => $resp; $($rest)*);
    };
    ($(($v:ident,$w:literal,$fn:ident,$req:ty,$resp:ty,$attr:tt,$pd:ident,$tr:ident,$tgt:ident);)*) => {
        define_gateway_trait!(@accum [] $($v $fn $req => $resp;)*);
    };
}

talos_app_protocol::gateway_api_manifest!(define_gateway_trait);

fn trajectory_unavailable() -> TalosError {
    TalosError::new(
        talos_error::ErrorCode::ServiceUnavailable,
        "This Gateway does not provide trajectory reads.",
    )
}

fn file_gateway_unavailable() -> TalosError {
    TalosError::new(
        talos_error::ErrorCode::ServiceUnavailable,
        "file API is not implemented by this gateway".to_string(),
    )
}
