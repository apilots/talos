//! Typed JSON-RPC request dispatch through the existing Gateway owner.
use super::*;

talos_app_protocol::gateway_method_policy! {
    app_server_dispatch_policy, standard;
    no_arg: TrajectoryCapabilities;
    reject:
        Initialize, DesktopStreamOpen, DesktopStreamSend, DesktopStreamClose,
        DesktopComputerIdentity, DesktopComputerEnroll, TurnStart, EventSubscribe, EventUnsubscribe;
}

macro_rules! dispatch_arm {
    (@policy reject $self:ident, $actor:ident, $variant:ident, $fn:ident, $params:ident) => {
        Err(ApiError::new(ErrorCode::InvalidRequest))
    };
    (@policy standard $self:ident, $actor:ident, ComputerLocal, $fn:ident, $params:ident) => {
        to_value(
            Box::pin(async move { $self.app.local_computer($actor).await })
                .await
                .map_err(talos_error_to_api_error)?,
        )
    };
    (@policy no_arg $self:ident, $actor:ident, $variant:ident, $fn:ident, $params:ident) => {
        to_value(
            Box::pin(async move { $self.gateway.$fn($actor).await })
                .await
                .map_err(talos_error_to_api_error)?,
        )
    };
    (@policy standard $self:ident, $actor:ident, TimelineRecover, $fn:ident, $params:ident) => {{
        let mut request = $params;
        request.replay_limit = Some(request.replay_limit.unwrap_or($self.replay_limit).max(1));
        to_value(
            Box::pin(async move { $self.gateway.$fn($actor, request).await })
                .await
                .map_err(talos_error_to_api_error)?,
        )
    }};
    (@policy standard $self:ident, $actor:ident, FileUpload, $fn:ident, $params:ident) => {{
        let FileUploadParams {
            request,
            data_base64,
        } = $params;
        let data =
            decode_file_upload_data(&data_base64, $self.app.files.limits().max_upload_bytes)?;
        let body = Box::pin(futures_util::stream::iter([Ok(data)]));
        to_value(
            Box::pin(async move { $self.gateway.upload_file($actor, request, body).await })
                .await
                .map_err(talos_error_to_api_error)?,
        )
    }};
    (@policy standard $self:ident, $actor:ident, AuthLoginStart, $fn:ident, $params:ident) => {
        to_value(
            Box::pin(async move {
                $self
                    .gateway
                    .start_cloud_login(
                        $actor,
                        $params,
                        talos_auth::CloudLoginPersistence::LocalCache,
                    )
                    .await
            })
            .await
            .map_err(talos_error_to_api_error)?,
        )
    };
    (@policy standard $self:ident, $actor:ident, $variant:ident, $fn:ident, $params:ident) => {
        to_value(
            Box::pin(async move { $self.gateway.$fn($actor, $params).await })
                .await
                .map_err(talos_error_to_api_error)?,
        )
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
                let scope=local_actor(actor,request.computer_id.as_deref())?;
                let actor=scope.as_ref();
                match request.params {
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
