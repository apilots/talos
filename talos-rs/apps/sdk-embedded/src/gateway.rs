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
        ArtifactPublish, AuthLogout, AuthLoginStart, AuthLoginStatus, AuthLoginCancel,
        AuthSessionRead, AuthSessionClear, UserCurrent;
    connections:
        ComputerList, ComputerRead, ComputerCreate, ComputerRename, ComputerDelete,
        ComputerSetStatus, ComputerRotateCredential;
}

// Subscribe before waiting for the shared client, then recheck ownership once
// the lock is available. A revoked request must never fall through to local.
macro_rules! dispatch_selected {
    ($this:ident, $method:ident($($arg:expr),*)) => {
        $this.account.check()?;
        if let Some(remote) = &$this.remote {
            return $this.account.run(async {
                let mut client = remote.client.lock().await;
                $this.account.check()?;
                client.$method($($arg),*).await
            }).await;
        }
    };
}

macro_rules! impl_embedded_gateway_client {
    (@accum [$($items:tt)*]) => {
        #[async_trait]
        impl GatewayClient for EmbeddedServerClient {
            $($items)*

            async fn local_computer(&mut self) -> TalosResult<talos_types::LocalComputerResponse> {
                self.account.check()?;
                self.runtime.gateway.local_computer(&self.account.actor).await
            }

            async fn clear_auth_session(
                &mut self,
                request: AuthSessionClearRequest,
            ) -> TalosResult<AuthSessionClearResponse> {
                let previous = self.retire_account()?;
                self.gateway()
                    .clear_auth_session(&previous, request)
                    .await
            }

            async fn auth_logout(
                &mut self,
                request: AuthLogoutRequest,
            ) -> TalosResult<AuthLogoutResponse> {
                let previous = self.retire_account()?;
                self.gateway().logout(&previous, request).await
            }

            async fn start_cloud_login(
                &mut self,
                request: CloudLoginStartRequest,
            ) -> TalosResult<CloudLoginStartResponse> {
                self.account.run(self.gateway().start_cloud_login(
                    &self.account.actor, request, CloudLoginPersistence::LocalCache,
                )).await
            }

            async fn cancel_cloud_login(
                &mut self,
                request: talos_auth::CloudLoginCancelRequest,
            ) -> TalosResult<talos_types::CloudLoginCancelResponse> {
                self.account.run(self.gateway().cancel_cloud_login(&self.account.actor, request)).await
            }

            async fn read_auth_session(
                &mut self,
                request: talos_types::AuthSessionReadRequest,
            ) -> TalosResult<talos_types::AuthSessionReadResponse> {
                self.account.run(self.gateway().read_auth_session(&self.account.actor, request)).await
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
                self.account.run(self.gateway().current_user(&self.account.actor, request)).await
            }

            async fn trajectory_capabilities(
                &mut self,
            ) -> TalosResult<talos_sdk::trajectory::TrajectoryCapabilitiesResponse> {
                dispatch_selected!(self, trajectory_capabilities());

                self.gateway().trajectory_capabilities(&self.account.actor).await
            }

            async fn open_timeline_stream(
                &mut self,
                request: SubscribeTimelineRequest,
            ) -> TalosResult<TimelineStreamSubscription> {
                dispatch_selected!(self, open_timeline_stream(request));

                self.open_embedded_timeline_stream(request).await
            }

            async fn unsubscribe_timeline(
                &mut self,
                request: EventUnsubscribeRequest,
            ) -> TalosResult<EventUnsubscribeResponse> {
                dispatch_selected!(self, unsubscribe_timeline(request));

                Ok(self.account.subscriptions.unsubscribe(request).await)
            }

            async fn start_turn(
                &mut self,
                mut request: StartTurnRequest,
            ) -> TalosResult<StartTurnResponse> {
                self.select_optional_computer(&mut request.node_id)?;
                dispatch_selected!(self, start_turn(request));

                self.start_embedded_turn(request).await
            }

            async fn upload_file(
                &mut self,
                request: FileUploadRequest,
                data: Bytes,
            ) -> TalosResult<FileUploadResponse> {
                dispatch_selected!(self, upload_file(request, data));

                self.upload_embedded_file(request, data).await
            }

            async fn read_file_content(
                &mut self,
                request: FileReadRequest,
            ) -> TalosResult<talos_sdk::FileDownloadResponse> {
                dispatch_selected!(self, read_file_content(request));

                self.read_embedded_file_content(request).await
            }

            async fn publish_artifact(
                &mut self,
                request: talos_types::ArtifactPublishRequest,
                data: Bytes,
            ) -> TalosResult<talos_types::ArtifactPublishResponse> {
                dispatch_selected!(self, publish_artifact(request, data));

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
                dispatch_selected!(self, $fn(request));
                self.account.run(self.gateway().$fn(&self.account.actor, request)).await
            }
        ] $($rest)*);
    };
    (@emit opt_node [$($items:tt)*] $fn:ident $req:ty => $resp:ty; $($rest:tt)*) => {
        impl_embedded_gateway_client!(@accum [
            $($items)*
            async fn $fn(&mut self, mut request: $req) -> TalosResult<$resp> {
                self.select_optional_computer(&mut request.node_id)?;
                dispatch_selected!(self, $fn(request));
                self.account.run(self.gateway().$fn(&self.account.actor, request)).await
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
                dispatch_selected!(self, $fn(request));
                self.account.run(self.gateway().$fn(&self.account.actor, request)).await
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
                dispatch_selected!(self, $fn(request));
                self.account.run(self.gateway().$fn(&self.account.actor, request)).await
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
                dispatch_selected!(self, $fn(request));
                self.account.run(self.gateway().$fn(&self.account.actor, request)).await
            }
        ] $($rest)*);
    };
    (@policy connections [$($items:tt)*] $target:ident $fn:ident $req:ty => $resp:ty; $($rest:tt)*) => {
        impl_embedded_gateway_client!(@accum [
            $($items)*
            async fn $fn(&mut self, request: $req) -> TalosResult<$resp> {
                if let Some(mut remote) = self.connections_client()? {
                    return self.account.run(remote.$fn(request)).await;
                }
                self.account.run(self.gateway().$fn(&self.account.actor, request)).await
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
