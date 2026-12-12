use async_trait::async_trait;
use talos_auth::{CloudLoginPersistence, CloudLoginStartRequest, CloudLoginStartResponse};
use talos_error::TalosResult;
use talos_service::{Actor, FileByteStream};
use talos_types::*;

pub use crate::ServiceGateway;

macro_rules! impl_service_gateway {
    (@accum [$($items:tt)*]) => {
        #[async_trait]
        impl crate::Gateway for ServiceGateway {
            $($items)*

            async fn read_managed_worker(&self, actor: &Actor) -> TalosResult<ManagedWorkerResponse> {
                ServiceGateway::read_managed_worker(self, actor).await
            }

            async fn create_managed_worker(&self, actor: &Actor) -> TalosResult<ManagedWorkerResponse> {
                ServiceGateway::create_managed_worker(self, actor).await
            }

            async fn start_turn(
                &self,
                actor: &Actor,
                source: talos_types::talos::SessionSource,
                request: StartTurnRequest,
                idempotency_key: Option<String>,
            ) -> TalosResult<StartTurnResponse> {
                ServiceGateway::start_turn(self, actor, source, request, idempotency_key).await
            }

            async fn trajectory_capabilities(
                &self,
                actor: &Actor,
            ) -> TalosResult<talos_agent_api::trajectory::TrajectoryCapabilitiesResponse> {
                self.service.trajectory_capabilities(actor).await
            }

            async fn start_mcp_authentication_with_origin(
                &self,
                actor: &Actor,
                request: McpAuthenticationStartRequest,
                callback_origin: Option<&str>,
            ) -> TalosResult<McpAuthenticationStartResponse> {
                self.service
                    .start_mcp_authentication_with_origin(actor, request, callback_origin)
                    .await
            }

            async fn upload_file(
                &self,
                actor: &Actor,
                request: FileUploadRequest,
                body: FileByteStream,
            ) -> TalosResult<FileUploadResponse> {
                ServiceGateway::upload_file(self, actor, request, body).await
            }

            async fn read_file_preview_capability(
                &self,
                request: FilePreviewReadRequest,
            ) -> TalosResult<FilePreviewBytes> {
                self.service.read_file_preview_capability(request).await
            }

            async fn start_cloud_login(
                &self,
                actor: &Actor,
                request: CloudLoginStartRequest,
                persistence: CloudLoginPersistence,
            ) -> TalosResult<CloudLoginStartResponse> {
                ServiceGateway::start_cloud_login(self, actor, request, persistence).await
            }

            async fn start(&self) -> TalosResult<()> {
                ServiceGateway::start(self).await
            }
        }
    };
    (@policy trajectory $($row:tt)*) => {
        impl_service_gateway!(@policy service $($row)*);
    };
    (@policy preview $($row:tt)*) => {
        impl_service_gateway!(@policy service $($row)*);
    };
    (@policy file $($row:tt)*) => {
        impl_service_gateway!(@policy local $($row)*);
    };
    (@policy local [$($items:tt)*] $fn:ident $req:ty => $resp:ty; $($rest:tt)*) => {
        impl_service_gateway!(@accum [
            $($items)*
            async fn $fn(&self, actor: &Actor, request: $req) -> TalosResult<$resp> {
                ServiceGateway::$fn(self, actor, request).await
            }
        ] $($rest)*);
    };
    (@policy service [$($items:tt)*] $fn:ident $req:ty => $resp:ty; $($rest:tt)*) => {
        impl_service_gateway!(@accum [
            $($items)*
            async fn $fn(&self, actor: &Actor, request: $req) -> TalosResult<$resp> {
                self.service.$fn(actor, request).await
            }
        ] $($rest)*);
    };
    (@policy skip [$($items:tt)*] $fn:ident $req:ty => $resp:ty; $($rest:tt)*) => {
        impl_service_gateway!(@accum [$($items)*] $($rest)*);
    };
    (@accum [$($items:tt)*] $variant:ident $fn:ident $req:ty => $resp:ty; $($rest:tt)*) => {
        gateway_default!($variant, impl_service_gateway, [$($items)*] $fn $req => $resp; $($rest)*);
    };
    ($(($v:ident,$w:literal,$fn:ident,$req:ty,$resp:ty,$attr:tt,$pd:ident,$tr:ident,$tgt:ident);)*) => {
        impl_service_gateway!(@accum [] $($v $fn $req => $resp;)*);
    };
}

talos_app_protocol::gateway_api_manifest!(impl_service_gateway);
