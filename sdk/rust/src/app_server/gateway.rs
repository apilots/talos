//! Existing product API delegation for this client transport.
use super::*;

macro_rules! impl_app_server_gateway_client {
    (@accum [$($items:tt)*]) => {
        #[async_trait]
        impl GatewayClient for AppServerClient {
            $($items)*

            async fn local_computer(&mut self) -> TalosResult<talos_types::LocalComputerResponse> {
                self.request_typed("computer/local", Option::<()>::None)
                    .await
            }

            async fn clear_auth_session(
                &mut self,
                request: AuthSessionClearRequest,
            ) -> TalosResult<AuthSessionClearResponse> {
                let response = self.request_typed("auth/session/clear", request).await?;
                self.actor_credentials = None;
                Ok(response)
            }

            async fn auth_logout(
                &mut self,
                request: AuthLogoutRequest,
            ) -> TalosResult<AuthLogoutResponse> {
                if let Some(http) = &self.computer_http {
                    http.invalidate_routes();
                    http.tasks.shutdown().await;
                }
                let response = self.request_typed("auth/logout", request).await?;
                self.actor_credentials = None;
                Ok(response)
            }

            async fn cloud_login_status(
                &mut self,
                request: CloudLoginStatusRequest,
            ) -> TalosResult<CloudLoginStatusResponse> {
                let response: CloudLoginStatusResponse =
                    self.request_typed("auth/login/status", request).await?;
                if let CloudLoginStatusResponse::Authenticated { access_token, .. } = &response {
                    self.actor_credentials = Some(existing_session_credentials(access_token.clone()));
                }
                Ok(response)
            }

            async fn trajectory_capabilities(
                &mut self,
            ) -> TalosResult<talos_agent_api::trajectory::TrajectoryCapabilitiesResponse> {
                match self
                    .request_typed("trajectory/capabilities", None::<()>)
                    .await
                {
                    Err(error) if super::response::trajectory_method_absent(&error) => Ok(
                        talos_agent_api::trajectory::TrajectoryCapabilitiesResponse {
                            supported: false,
                        },
                    ),
                    result => result,
                }
            }

            async fn open_timeline_stream(
                &mut self,
                request: SubscribeTimelineRequest,
            ) -> TalosResult<TimelineStreamSubscription> {
                if self.computer_http.is_some() {
                    return self.open_remote_timeline(request).await;
                }
                let session_id = request.session_id.clone();
                let (tx, rx) = mpsc::channel(256);
                let (close, close_rx) = oneshot::channel();
                let (message_queue_tx, message_queue_rx) = mpsc::channel(256);
                let (automation_tx, automation_rx) = mpsc::channel(256);
                let route = SubscriptionStream {
                    release: None,
                    close: Some(close),
                    session_id,
                    sender: tx,
                    message_queue_sender: message_queue_tx,
                    automation_sender: automation_tx,
                };
                let value = self.request_stdio("event/subscribe", request, Some(route)).await?;
                let response = serde_json::from_value(value).map_err(|error| {
                    TalosError::internal_with_source(
                        "App-server communication failed; technical details were withheld.",
                        error,
                    )
                })?;
                Ok(TimelineStreamSubscription {
                    response,
                    stream: TimelineEventStream::with_termination(rx, close_rx),
                    message_queue_changes: MessageQueueChangeStream::new(message_queue_rx),
                    automation_changes: AutomationChangeStream::new(automation_rx),
                })
            }

            async fn unsubscribe_timeline(
                &mut self,
                request: EventUnsubscribeRequest,
            ) -> TalosResult<EventUnsubscribeResponse> {
                if let Some(http) = &self.computer_http {
                    return Ok(http.tasks.unsubscribe(request).await);
                }
                self.subscription_senders
                    .lock()
                    .await
                    .remove(&request.subscription_id);
                self.request_typed("event/unsubscribe", request).await
            }

            async fn upload_file(
                &mut self,
                request: talos_types::FileUploadRequest,
                data: bytes::Bytes,
            ) -> TalosResult<talos_types::FileUploadResponse> {
                if let Some(http) = self.computer_http.as_ref().filter(|http| http.routes.is_some()) {
                    return http.post_multipart("v1/files", files::encode_multipart(&request, &data, "file")?).await;
                }
                self.request_typed("file/upload", files::file_upload_params(request, data))
                    .await
            }

            async fn read_file_content(
                &mut self,
                request: talos_types::FileReadRequest,
            ) -> TalosResult<crate::FileDownloadResponse> {
                use base64::Engine;
                let response: talos_types::FileContentResponse = match &self.computer_http {
                    Some(http) => http.read_file_content(&request).await?,
                    None => self.request_typed("file/content", &request).await?,
                };
                if response.file.file_id != request.file_id {
                    return Err(TalosError::internal("Unexpected File content response."));
                }
                let data = base64::engine::general_purpose::STANDARD
                    .decode(response.data_base64)
                    .map_err(|error| {
                        TalosError::internal_with_source(
                            "File content response contains invalid base64.",
                            error,
                        )
                    })?;
                Ok(crate::FileDownloadResponse {
                    file: response.file,
                    data: data.into(),
                })
            }

            async fn publish_artifact(
                &mut self,
                request: talos_types::ArtifactPublishRequest,
                data: bytes::Bytes,
            ) -> TalosResult<talos_types::ArtifactPublishResponse> {
                if let Some(http) = &self.computer_http {
                    return http.publish_artifact(request, data).await;
                }
                self.request_typed(
                    "artifact/publish",
                    files::artifact_publish_params(request, data),
                )
                .await
            }

            async fn list_artifacts(
                &mut self,
                request: talos_types::ArtifactListRequest,
            ) -> TalosResult<talos_types::ArtifactListResponse> {
                if let Some(http) = &self.computer_http {
                    return http.list_artifacts(request).await;
                }
                self.request_typed("artifact/list", request).await
            }

            async fn shutdown(&mut self) -> TalosResult<()> {
                self.shutdown().await
            }
        }
    };
    (@policy manual [$($items:tt)*] $fn:ident $wire:literal $req:ty => $resp:ty; $($rest:tt)*) => {
        impl_app_server_gateway_client!(@accum [$($items)*] $($rest)*);
    };
    (@accum [$($items:tt)*] $variant:ident $($row:tt)*) => {
        sdk_client_policy!($variant, impl_app_server_gateway_client, [$($items)*] $($row)*);
    };
    (@policy $kind:ident [$($items:tt)*] $fn:ident $wire:literal $req:ty => $resp:ty; $($rest:tt)*) => {
        impl_app_server_gateway_client!(@accum [
            $($items)*
            async fn $fn(&mut self, request: $req) -> TalosResult<$resp> {
                self.request_typed($wire, request).await
            }
        ] $($rest)*);
    };
    ($(($v:ident,$w:literal,$fn:ident,$req:ty,$resp:ty,$attr:tt,$pd:ident,$tr:ident,$tgt:ident);)*) => {
        impl_app_server_gateway_client!(@accum [] $($v $fn $w $req => $resp;)*);
    };
}

talos_app_protocol::gateway_api_manifest!(impl_app_server_gateway_client);
