use async_trait::async_trait;
use bytes::Bytes;
use talos_agent_api::TimelineEvent;
use talos_auth::{CloudLoginStatusRequest, CloudLoginStatusResponse};
use talos_error::{TalosError, TalosResult};
use talos_types::{
    AuthLogoutRequest, AuthLogoutResponse, AuthSessionClearRequest, AuthSessionClearResponse,
    EventUnsubscribeRequest, EventUnsubscribeResponse, FileReadRequest, FileUploadRequest,
    FileUploadResponse, SubscribeTimelineRequest, SubscribeTimelineResponse,
};
use tokio::sync::mpsc;

pub struct TimelineEventStream {
    receiver: mpsc::Receiver<TimelineEvent>,
    close: Option<tokio::sync::oneshot::Receiver<talos_error::ApiError>>,
}

pub struct TimelineStreamSubscription {
    pub response: SubscribeTimelineResponse,
    pub stream: TimelineEventStream,
    pub message_queue_changes: MessageQueueChangeStream,
    pub automation_changes: AutomationChangeStream,
}

/// Live invalidations are not replayed. Read current state on connection and
/// whenever the server publishes a newer revision.
pub struct ChangeStream<T> {
    receiver: mpsc::Receiver<T>,
}

impl<T> ChangeStream<T> {
    pub fn new(receiver: mpsc::Receiver<T>) -> Self {
        Self { receiver }
    }

    pub async fn recv(&mut self) -> Option<T> {
        self.receiver.recv().await
    }
}

pub type AutomationChangeStream = ChangeStream<talos_types::AutomationChangedNotification>;
pub type MessageQueueChangeStream = ChangeStream<talos_types::MessageQueueChangedNotification>;

impl TimelineEventStream {
    pub fn new(receiver: mpsc::Receiver<TimelineEvent>) -> Self {
        Self {
            receiver,
            close: None,
        }
    }

    pub fn with_close_error(
        receiver: mpsc::Receiver<TimelineEvent>,
        close: tokio::sync::oneshot::Receiver<talos_error::ApiError>,
    ) -> Self {
        Self {
            receiver,
            close: Some(close),
        }
    }

    pub async fn recv(&mut self) -> TalosResult<TimelineEvent> {
        if let Some(event) = self.receiver.recv().await {
            return Ok(event);
        }
        if let Some(close) = self.close.take() {
            if let Ok(error) = close.await {
                return Err(error.into());
            }
        }
        Err(TalosError::internal("timeline event stream closed"))
    }

    pub fn into_inner(self) -> mpsc::Receiver<TimelineEvent> {
        self.receiver
    }
}

macro_rules! define_gateway_client {
    ($(($variant:ident,$wire:literal,$method:ident,$req:ty,$res:ty,$attrs:tt,$params:ident,$transfer:ident,$target:ident);)*) => {
        define_gateway_client!(@collect [] $($variant $method $req => $res;)*);
    };
    (@collect [$($items:tt)*] $variant:ident $($row:tt)*) => {
        sdk_client_policy!($variant, define_gateway_client, [$($items)*] $($row)*);
    };
    (@policy manual [$($items:tt)*] $method:ident $req:ty => $res:ty; $($rest:tt)*) => {
        define_gateway_client!(@collect [$($items)*] $($rest)*);
    };
    (@policy standard [$($items:tt)*] $method:ident $req:ty => $res:ty; $($rest:tt)*) => {
        define_gateway_client!(@collect [
            $($items)*
            async fn $method(&mut self, request: $req) -> TalosResult<$res>;
        ] $($rest)*);
    };
    (@policy file [$($items:tt)*] $method:ident $req:ty => $res:ty; $($rest:tt)*) => {
        define_gateway_client!(@collect [
            $($items)*
            async fn $method(&mut self, _request: $req) -> TalosResult<$res> {
                Err(file_client_unavailable())
            }
        ] $($rest)*);
    };
    (@policy trajectory [$($items:tt)*] $method:ident $req:ty => $res:ty; $($rest:tt)*) => {
        define_gateway_client!(@collect [
            $($items)*
            async fn $method(&mut self, _request: $req) -> TalosResult<$res> {
                Err(TalosError::new(
                    talos_error::ErrorCode::ServiceUnavailable,
                    "This SDK implementation does not support trajectory reads.",
                ))
            }
        ] $($rest)*);
    };
    (@collect [$($items:tt)*]) => {
        /// Typed Gateway operations, including authenticated Computer management
        /// and the server-owned Session queue. Handle newly issued credentials
        /// as one-time secrets. Removing a Computer preserves history and files.
        #[async_trait]
        pub trait GatewayClient: Send {
            $($items)*

            /// Reads the Gateway's embedded Worker without exposing credentials.
            async fn local_computer(&mut self) -> TalosResult<talos_types::LocalComputerResponse>;

            /// Reports the connected Gateway's managed Worker capability.
            async fn read_managed_worker(&mut self) -> TalosResult<talos_types::ManagedWorkerResponse>;
            async fn create_managed_worker(&mut self) -> TalosResult<talos_types::ManagedWorkerResponse>;

            async fn auth_logout(&mut self, request: AuthLogoutRequest) -> TalosResult<AuthLogoutResponse>;
            async fn clear_auth_session(
                &mut self,
                request: AuthSessionClearRequest,
            ) -> TalosResult<AuthSessionClearResponse>;
            async fn cloud_login_status(
                &mut self,
                request: CloudLoginStatusRequest,
            ) -> TalosResult<CloudLoginStatusResponse>;

            async fn trajectory_capabilities(
                &mut self,
            ) -> TalosResult<talos_agent_api::trajectory::TrajectoryCapabilitiesResponse> {
                Ok(talos_agent_api::trajectory::TrajectoryCapabilitiesResponse { supported: false })
            }

            async fn open_timeline_stream(
                &mut self,
                request: SubscribeTimelineRequest,
            ) -> TalosResult<TimelineStreamSubscription>;
            async fn unsubscribe_timeline(
                &mut self,
                request: EventUnsubscribeRequest,
            ) -> TalosResult<EventUnsubscribeResponse>;

            /// Uploads bytes through the App Server file transport envelope.
            async fn upload_file(
                &mut self,
                _request: FileUploadRequest,
                _data: Bytes,
            ) -> TalosResult<FileUploadResponse> {
                Err(file_client_unavailable())
            }

            /// Reads authorized bytes without exposing the wire base64 encoding.
            async fn read_file_content(
                &mut self,
                _request: FileReadRequest,
            ) -> TalosResult<crate::FileDownloadResponse> {
                Err(file_client_unavailable())
            }

            async fn shutdown(&mut self) -> TalosResult<()>;
        }
    };
}

talos_app_protocol::gateway_api_manifest!(define_gateway_client);

fn file_client_unavailable() -> TalosError {
    TalosError::internal("file API is not implemented by this gateway client")
}
