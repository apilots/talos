//! Typed JSON-RPC request dispatch through the existing Gateway owner.
use super::*;
use futures_util::future::BoxFuture;

talos_app_protocol::gateway_method_policy! {
    app_server_dispatch_policy, standard;
    no_arg: TrajectoryCapabilities, ComputerLocal;
    reject:
        Initialize, DesktopStreamOpen, DesktopStreamSend, DesktopStreamClose,
        DesktopComputerIdentity, DesktopComputerEnroll, TurnStart, EventSubscribe, EventUnsubscribe;
}

macro_rules! dispatch_arm {
    (@respond $call:expr) => {
        Ok(Box::pin(async move {
            to_value($call.await.map_err(talos_error_to_api_error)?)
        }))
    };
    (@policy reject $self:ident, $actor:ident, $variant:ident, $fn:ident, $params:ident) => {
        Err(ApiError::new(ErrorCode::InvalidRequest))
    };
    (@policy no_arg $self:ident, $actor:ident, $variant:ident, $fn:ident, $params:ident) => {
        dispatch_arm!(@respond $self.gateway.$fn($actor))
    };
    (@policy standard $self:ident, $actor:ident, TimelineRecover, $fn:ident, $params:ident) => {{
        let mut request = $params;
        request.replay_limit = Some(request.replay_limit.unwrap_or($self.replay_limit).max(1));
        dispatch_arm!(@respond $self.gateway.$fn($actor, request))
    }};
    (@policy standard $self:ident, $actor:ident, FileUpload, $fn:ident, $params:ident) => {{
        dispatch_arm!(@bytes $self, $actor, $fn, $params)
    }};
    (@policy standard $self:ident, $actor:ident, ArtifactPublish, $fn:ident, $params:ident) => {{
        dispatch_arm!(@bytes $self, $actor, $fn, $params)
    }};
    (@bytes $self:ident, $actor:ident, $fn:ident, $params:ident) => {{
        let request = $params.request;
        let data_base64 = $params.data_base64;
        let data = decode_file_upload_data(&data_base64, $self.gateway.max_upload_bytes())?;
        let body = Box::pin(futures_util::stream::iter([Ok(data)]));
        dispatch_arm!(@respond $self.gateway.$fn($actor, request, body))
    }};
    (@policy standard $self:ident, $actor:ident, AuthLoginStart, $fn:ident, $params:ident) => {
        dispatch_arm!(@respond $self.gateway.start_cloud_login(
            $actor,
            $params,
            talos_auth::CloudLoginPersistence::LocalCache,
        ))
    };
    (@policy standard $self:ident, $actor:ident, $variant:ident, $fn:ident, $params:ident) => {
        dispatch_arm!(@respond $self.gateway.$fn($actor, $params))
    };
}

macro_rules! impl_dispatch_request {
    ($(
        (
            $variant:ident,
            $wire:literal,
            $fn:ident,
            $req:ty,
            $resp:ty,
            [ $(#[$attr:meta])* ],
            $param_def:ident,
            $transfer:ident,
            $target:ident
        );
    )*) => {
        impl TalosApplicationAdapter {
            pub(super) async fn dispatch_request(
                &self,
                actor: &Actor,
                request: ClientRequest,
            ) -> ApplicationResult<ApplicationResponse> {
                let scope = local_actor(actor, request.computer_id.as_deref())?;
                let call = self.gateway_future(scope.as_ref(), request.params)?;
                call.await
            }

            // Release the manifest-wide match frame before polling the selected gateway call.
            fn gateway_future<'a>(
                &'a self,
                actor: &'a Actor,
                params: ClientRequestParams,
            ) -> ApplicationResult<BoxFuture<'a, ApplicationResult<ApplicationResponse>>> {
                match params {
                    $(
                        ClientRequestParams::$variant(params) => {
                            let _ = &params;
                            app_server_dispatch_policy!($variant, dispatch_arm, self, actor, $variant, $fn, params)
                        }
                    )*
                }
            }
        }
    };
}

talos_app_protocol::gateway_api_manifest!(impl_dispatch_request);
