//! Existing product API delegation for this client transport.
use super::*;

mod timeline;
mod transport;

talos_app_protocol::gateway_method_policy! {
    embedded_client_policy, standard;
    skip:
        Initialize, DesktopStreamOpen, DesktopStreamSend, DesktopStreamClose,
        DesktopComputerIdentity, DesktopComputerEnroll,
        FilePreviewPrepare, FilePreviewRead, FilePreviewClose, ComputerLocal,
        TrajectoryCapabilities, TurnStart, EventUnsubscribe, FileUpload, FileContent,
        ArtifactPublish, AuthLogout, AuthLoginStart, AuthLoginStatus, AuthSessionClear, UserCurrent;
    connections:
        ComputerList, ComputerRead, ComputerCreate, ComputerRename, ComputerDelete,
        ComputerSetStatus, ComputerRotateCredential;
}

macro_rules! impl_embedded_gateway_client {
    (@accum [$($items:tt)*]) => {
        #[async_trait]
        impl GatewayClient for EmbeddedServerClient {
            $($items)*

            async fn local_computer(&mut self) -> TalosResult<talos_types::LocalComputerResponse> {
                self.runtime.gateway.local_computer(&self.actor).await
            }

            async fn clear_auth_session(
                &mut self,
                request: AuthSessionClearRequest,
            ) -> TalosResult<AuthSessionClearResponse> {
                self.gateway()
                    .clear_auth_session(&self.actor, request)
                    .await
            }

            async fn auth_logout(
                &mut self,
                request: AuthLogoutRequest,
            ) -> TalosResult<AuthLogoutResponse> {
                self.gateway().logout(&self.actor, request).await
            }

            async fn start_cloud_login(
                &mut self,
                request: CloudLoginStartRequest,
            ) -> TalosResult<CloudLoginStartResponse> {
                if let Some(remote) = &self.remote {
                    return remote.lock().await.start_cloud_login(request).await;
                }

                self.gateway()
                    .start_cloud_login(&self.actor, request, CloudLoginPersistence::LocalCache)
                    .await
            }

            async fn cloud_login_status(
                &mut self,
                request: CloudLoginStatusRequest,
            ) -> TalosResult<CloudLoginStatusResponse> {
                self.refresh_embedded_login(request).await
            }

            async fn current_user(
                &mut self,
                request: UserCurrentRequest,
            ) -> TalosResult<UserCurrentResponse> {
                self.gateway().current_user(&self.actor, request).await
            }

            async fn trajectory_capabilities(
                &mut self,
            ) -> TalosResult<talos_sdk::trajectory::TrajectoryCapabilitiesResponse> {
                if let Some(remote) = &self.remote {
                    return remote.lock().await.trajectory_capabilities().await;
                }

                self.gateway().trajectory_capabilities(&self.actor).await
            }

            async fn open_timeline_stream(
                &mut self,
                request: SubscribeTimelineRequest,
            ) -> TalosResult<TimelineStreamSubscription> {
                if let Some(remote) = &self.remote {
                    return remote.lock().await.open_timeline_stream(request).await;
                }

                self.open_embedded_timeline_stream(request).await
            }

            async fn unsubscribe_timeline(
                &mut self,
                request: EventUnsubscribeRequest,
            ) -> TalosResult<EventUnsubscribeResponse> {
                if let Some(remote) = &self.remote {
                    return remote.lock().await.unsubscribe_timeline(request).await;
                }

                Ok(self.subscriptions.unsubscribe(request).await)
            }

            async fn start_turn(
                &mut self,
                mut request: StartTurnRequest,
            ) -> TalosResult<StartTurnResponse> {
                self.select_optional_computer(&mut request.node_id)?;
                if let Some(remote) = &self.remote {
                    return remote.lock().await.start_turn(request).await;
                }

                self.start_embedded_turn(request).await
            }

            async fn upload_file(
                &mut self,
                request: FileUploadRequest,
                data: Bytes,
            ) -> TalosResult<FileUploadResponse> {
                if let Some(remote) = &self.remote {
                    return remote.lock().await.upload_file(request, data).await;
                }

                self.upload_embedded_file(request, data).await
            }

            async fn read_file_content(
                &mut self,
                request: FileReadRequest,
            ) -> TalosResult<talos_sdk::FileDownloadResponse> {
                if let Some(remote) = &self.remote {
                    return remote.lock().await.read_file_content(request).await;
                }

                self.read_embedded_file_content(request).await
            }

            async fn publish_artifact(
                &mut self,
                request: talos_types::ArtifactPublishRequest,
                data: Bytes,
            ) -> TalosResult<talos_types::ArtifactPublishResponse> {
                if let Some(remote) = &self.remote {
                    return remote.lock().await.publish_artifact(request, data).await;
                }

                self.publish_embedded_artifact(request, data).await
            }

            async fn shutdown(&mut self) -> TalosResult<()> {
                self.shutdown_embedded_runtime().await
            }
        }
    };
    (@accum [$($items:tt)*] $variant:ident $($row:tt)*) => {
        embedded_client_policy!($variant, impl_embedded_gateway_client, [$($items)*] $($row)*);
    };
    (@policy standard [$($items:tt)*] none $fn:ident $req:ty => $resp:ty; $($rest:tt)*) => {
        impl_embedded_gateway_client!(@emit delegate [$($items)*] $fn $req => $resp; $($rest)*);
    };
    (@policy standard [$($items:tt)*] opt_node_id $fn:ident $req:ty => $resp:ty; $($rest:tt)*) => {
        impl_embedded_gateway_client!(@emit opt_node [$($items)*] $fn $req => $resp; $($rest)*);
    };
    (@policy standard [$($items:tt)*] req_computer_id $fn:ident $req:ty => $resp:ty; $($rest:tt)*) => {
        impl_embedded_gateway_client!(@emit req_computer [$($items)*] $fn $req => $resp; $($rest)*);
    };
    (@policy standard [$($items:tt)*] req_node_id $fn:ident $req:ty => $resp:ty; $($rest:tt)*) => {
        impl_embedded_gateway_client!(@emit req_node [$($items)*] $fn $req => $resp; $($rest)*);
    };
    (@policy standard [$($items:tt)*] agent_ref_node_id $fn:ident $req:ty => $resp:ty; $($rest:tt)*) => {
        impl_embedded_gateway_client!(@emit agent_ref_node [$($items)*] $fn $req => $resp; $($rest)*);
    };
    (@emit delegate [$($items:tt)*] $fn:ident $req:ty => $resp:ty; $($rest:tt)*) => {
        impl_embedded_gateway_client!(@accum [
            $($items)*
            async fn $fn(&mut self, request: $req) -> TalosResult<$resp> {
                if let Some(remote) = &self.remote {
                    return remote.lock().await.$fn(request).await;
                }
                self.gateway().$fn(&self.actor, request).await
            }
        ] $($rest)*);
    };
    (@emit opt_node [$($items:tt)*] $fn:ident $req:ty => $resp:ty; $($rest:tt)*) => {
        impl_embedded_gateway_client!(@accum [
            $($items)*
            async fn $fn(&mut self, mut request: $req) -> TalosResult<$resp> {
                self.select_optional_computer(&mut request.node_id)?;
                if let Some(remote) = &self.remote {
                    return remote.lock().await.$fn(request).await;
                }
                self.gateway().$fn(&self.actor, request).await
            }
        ] $($rest)*);
    };
    (@emit req_computer [$($items:tt)*] $fn:ident $req:ty => $resp:ty; $($rest:tt)*) => {
        impl_embedded_gateway_client!(@accum [
            $($items)*
            async fn $fn(&mut self, mut request: $req) -> TalosResult<$resp> {
                self.select_computer(&request.computer_id)?;
                if self.remote.is_none() {
                    request.computer_id = talos_types::LOCAL_COMPUTER_ID.into();
                }
                if let Some(remote) = &self.remote {
                    return remote.lock().await.$fn(request).await;
                }
                self.gateway().$fn(&self.actor, request).await
            }
        ] $($rest)*);
    };
    (@emit req_node [$($items:tt)*] $fn:ident $req:ty => $resp:ty; $($rest:tt)*) => {
        impl_embedded_gateway_client!(@accum [
            $($items)*
            async fn $fn(&mut self, mut request: $req) -> TalosResult<$resp> {
                self.select_computer(&request.node_id)?;
                if self.remote.is_none() {
                    request.node_id = talos_types::LOCAL_COMPUTER_ID.into();
                }
                if let Some(remote) = &self.remote {
                    return remote.lock().await.$fn(request).await;
                }
                self.gateway().$fn(&self.actor, request).await
            }
        ] $($rest)*);
    };
    (@emit agent_ref_node [$($items:tt)*] $fn:ident $req:ty => $resp:ty; $($rest:tt)*) => {
        impl_embedded_gateway_client!(@accum [
            $($items)*
            async fn $fn(&mut self, mut request: $req) -> TalosResult<$resp> {
                self.select_computer(&request.agent_ref.node_id)?;
                if self.remote.is_none() {
                    request.agent_ref.node_id = talos_types::LOCAL_COMPUTER_ID.into();
                }
                if let Some(remote) = &self.remote {
                    return remote.lock().await.$fn(request).await;
                }
                self.gateway().$fn(&self.actor, request).await
            }
        ] $($rest)*);
    };
    (@policy connections [$($items:tt)*] $target:ident $fn:ident $req:ty => $resp:ty; $($rest:tt)*) => {
        impl_embedded_gateway_client!(@accum [
            $($items)*
            async fn $fn(&mut self, request: $req) -> TalosResult<$resp> {
                if let Some(mut remote) = self.connections_client()? {
                    return remote.$fn(request).await;
                }
                self.gateway().$fn(&self.actor, request).await
            }
        ] $($rest)*);
    };
    (@policy skip [$($items:tt)*] $target:ident $fn:ident $req:ty => $resp:ty; $($rest:tt)*) => {
        impl_embedded_gateway_client!(@accum [$($items)*] $($rest)*);
    };
    ($(($v:ident,$w:literal,$fn:ident,$req:ty,$resp:ty,$attr:tt,$pd:ident,$tr:ident,$tgt:ident);)*) => {
        impl_embedded_gateway_client!(@accum [] $($v $tgt $fn $req => $resp;)*);
    };
}

talos_app_protocol::gateway_api_manifest!(impl_embedded_gateway_client);
