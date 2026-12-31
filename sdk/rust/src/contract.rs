use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};

use async_trait::async_trait;
use bytes::Bytes;
use talos_agent_api::{TimelineEvent, TimelineSubscriptionMessage};
use talos_app_protocol::events::{SubscriptionTerminatedEvent, SubscriptionTerminatedReason};
use talos_auth::{CloudLoginStatusRequest, CloudLoginStatusResponse};
use talos_error::{TalosError, TalosResult};
use talos_types::{
    ArtifactListRequest, ArtifactListResponse, ArtifactPublishRequest, ArtifactPublishResponse,
    AuthLogoutRequest, AuthLogoutResponse, AuthSessionClearRequest, AuthSessionClearResponse,
    EventUnsubscribeRequest, EventUnsubscribeResponse, FileReadRequest, FileUploadRequest,
    FileUploadResponse, SubscribeTimelineRequest, SubscribeTimelineResponse,
};
use tokio::sync::mpsc;
use tokio::sync::oneshot;

pub struct TimelineEventStream {
    receiver: mpsc::Receiver<TimelineEvent>,
    close: Option<CloseSignal>,
}

enum CloseSignal {
    Error(oneshot::Receiver<talos_error::ApiError>),
    Termination(oneshot::Receiver<SubscriptionTerminatedEvent>),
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

    /// Dropping an optional invalidation stream opts out. A full live stream
    /// requires a resubscribe, never a blocked Timeline or a silent gap.
    pub(crate) fn try_publish(
        sender: &mpsc::Sender<T>,
        change: T,
    ) -> Option<SubscriptionTerminatedEvent> {
        match sender.try_send(change) {
            Ok(()) | Err(mpsc::error::TrySendError::Closed(_)) => None,
            Err(mpsc::error::TrySendError::Full(_)) => Some(lagged()),
        }
    }

    pub async fn recv(&mut self) -> Option<T> {
        self.receiver.recv().await
    }
}

pub(crate) fn lagged() -> SubscriptionTerminatedEvent {
    SubscriptionTerminatedEvent {
        reason: SubscriptionTerminatedReason::Lagged,
        message: "Subscription consumer fell behind. Reconnect to refresh state.".into(),
        error: Some(talos_error::ApiError::new(
            talos_error::ErrorCode::ServiceUnavailable,
        )),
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
            close: Some(CloseSignal::Error(close)),
        }
    }

    pub fn with_termination(
        receiver: mpsc::Receiver<TimelineEvent>,
        close: oneshot::Receiver<SubscriptionTerminatedEvent>,
    ) -> Self {
        Self {
            receiver,
            close: Some(CloseSignal::Termination(close)),
        }
    }

    pub async fn recv(&mut self) -> TalosResult<TimelineEvent> {
        self.recv_with_termination().await.map_err(|closed| {
            closed
                .error
                .map(TalosError::from)
                .unwrap_or_else(|| TalosError::internal("timeline event stream closed"))
        })
    }

    /// Preserve the typed end of the stream when bridging to another transport.
    pub async fn recv_with_termination(
        &mut self,
    ) -> Result<TimelineEvent, Box<SubscriptionTerminatedEvent>> {
        if let Some(event) = self.receiver.recv().await {
            return Ok(event);
        }
        let mut closed = SubscriptionTerminatedEvent {
            reason: SubscriptionTerminatedReason::Interrupted,
            message: "timeline event stream closed".into(),
            error: None,
        };
        match self.close.as_mut() {
            Some(CloseSignal::Error(rx)) => closed.error = rx.await.ok(),
            Some(CloseSignal::Termination(rx)) => {
                if let Ok(event) = rx.await {
                    closed = event;
                }
            }
            None => {}
        }
        self.close = None;
        Err(Box::new(closed))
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

            /// Reads the Gateway's embedded execution runtime without exposing credentials.
            async fn local_computer(&mut self) -> TalosResult<talos_types::LocalComputerResponse>;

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

            /// Publishes an immutable Session artifact revision from bounded bytes.
            async fn publish_artifact(
                &mut self,
                _request: ArtifactPublishRequest,
                _data: Bytes,
            ) -> TalosResult<ArtifactPublishResponse> {
                Err(file_client_unavailable())
            }

            /// Lists authorized Session artifacts or the caller's saved artifact library.
            async fn list_artifacts(
                &mut self,
                _request: ArtifactListRequest,
            ) -> TalosResult<ArtifactListResponse> {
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

/// Owns the live HTTP or embedded timeline readers shared by a client's clones.
#[derive(Default, Clone)]
pub struct TimelineReaders(Arc<Mutex<Readers>>);

#[derive(Default)]
struct Readers {
    tasks: HashMap<String, tokio::task::JoinHandle<()>>,
    closed: bool,
}

impl Drop for Readers {
    fn drop(&mut self) {
        for task in self.tasks.values() {
            task.abort();
        }
    }
}

struct ReaderRegistration {
    readers: Weak<Mutex<Readers>>,
    subscription_id: String,
}

impl Drop for ReaderRegistration {
    fn drop(&mut self) {
        let Some(readers) = self.readers.upgrade() else {
            return;
        };
        let mut readers = readers.lock().expect("timeline readers lock");
        // An unsubscribe or replacement may already have taken this handle.
        if readers
            .tasks
            .get(&self.subscription_id)
            .is_some_and(|task| Some(task.id()) == tokio::task::try_id())
        {
            readers.tasks.remove(&self.subscription_id);
        }
    }
}

impl TimelineReaders {
    pub fn open(
        &self,
        response: SubscribeTimelineResponse,
        events: impl futures_util::Stream<Item = TimelineSubscriptionMessage> + Send + 'static,
    ) -> TalosResult<TimelineStreamSubscription> {
        // Register under the same lock as completion, including immediate EOF.
        let mut readers = self.0.lock().expect("timeline readers lock");
        if readers.closed {
            return Err(TalosError::new(
                talos_error::ErrorCode::ServiceUnavailable,
                "The timeline client is shut down.",
            ));
        }
        let subscription_id = response.subscription_id.clone();
        let registration = ReaderRegistration {
            readers: Arc::downgrade(&self.0),
            subscription_id: subscription_id.clone(),
        };
        let (task, stream) =
            TimelineStreamSubscription::project_reader(response, events, Some(registration));
        if let Some(previous) = readers.tasks.insert(subscription_id, task) {
            previous.abort();
        }
        Ok(stream)
    }

    pub async fn unsubscribe(&self, request: EventUnsubscribeRequest) -> EventUnsubscribeResponse {
        let task = self
            .0
            .lock()
            .expect("timeline readers lock")
            .tasks
            .remove(&request.subscription_id);
        let unsubscribed = task.is_some();
        if let Some(task) = task {
            task.abort();
            let _ = task.await;
        }
        EventUnsubscribeResponse {
            subscription_id: request.subscription_id,
            unsubscribed,
        }
    }

    fn stop_readers(&self) -> HashMap<String, tokio::task::JoinHandle<()>> {
        let tasks = {
            let mut readers = self.0.lock().expect("timeline readers lock");
            readers.closed = true;
            std::mem::take(&mut readers.tasks)
        };
        for task in tasks.values() {
            task.abort();
        }
        tasks
    }

    /// Reject new subscriptions and cancel active readers without awaiting their tasks.
    pub fn abort(&self) {
        drop(self.stop_readers());
    }

    pub async fn shutdown(&self) {
        for task in self.stop_readers().into_values() {
            let _ = task.await;
        }
    }
}

impl TimelineStreamSubscription {
    /// Ordinary SDK consumers poll active state separately. Only forwarding
    /// transports need the full ordered stream of volatile and durable updates.
    pub fn project(
        response: SubscribeTimelineResponse,
        events: impl futures_util::Stream<Item = TimelineSubscriptionMessage> + Send + 'static,
    ) -> (tokio::task::JoinHandle<()>, Self) {
        Self::project_reader(response, events, None)
    }

    fn project_reader(
        response: SubscribeTimelineResponse,
        events: impl futures_util::Stream<Item = TimelineSubscriptionMessage> + Send + 'static,
        registration: Option<ReaderRegistration>,
    ) -> (tokio::task::JoinHandle<()>, Self) {
        let (tx, rx) = tokio::sync::mpsc::channel(256);
        let (close_tx, close_rx) = tokio::sync::oneshot::channel();
        let (message_queue_tx, message_queue_rx) = tokio::sync::mpsc::channel(256);
        let (automation_tx, automation_rx) = tokio::sync::mpsc::channel(256);
        let task = tokio::spawn(async move {
            use futures_util::StreamExt;
            let _registration = registration;
            let mut events = std::pin::pin!(events);
            loop {
                let message = tokio::select! {
                    _ = tx.closed() => return,
                    message = events.next() => match message {
                        Some(message) => message,
                        None => return,
                    },
                };
                match message {
                    // Match the App Server SDK's timeline-only contract; callers
                    // read volatile display state through get_active_turn.
                    TimelineSubscriptionMessage::ActiveTurnChanged(_) => {}
                    TimelineSubscriptionMessage::Event(event) => {
                        if tx.send(*event).await.is_err() {
                            return;
                        }
                    }
                    TimelineSubscriptionMessage::MessageQueueChanged(change) => {
                        if let Some(closed) =
                            MessageQueueChangeStream::try_publish(&message_queue_tx, change)
                        {
                            let _ = close_tx.send(closed);
                            return;
                        }
                    }
                    TimelineSubscriptionMessage::AutomationChanged(change) => {
                        if let Some(closed) =
                            AutomationChangeStream::try_publish(&automation_tx, change)
                        {
                            let _ = close_tx.send(closed);
                            return;
                        }
                    }
                    TimelineSubscriptionMessage::Closed(closed) => {
                        let _ = close_tx.send(*closed);
                        return;
                    }
                }
            }
        });
        (
            task,
            TimelineStreamSubscription {
                response,
                stream: TimelineEventStream::with_termination(rx, close_rx),
                message_queue_changes: MessageQueueChangeStream::new(message_queue_rx),
                automation_changes: AutomationChangeStream::new(automation_rx),
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(id: &str) -> SubscribeTimelineResponse {
        SubscribeTimelineResponse {
            subscription_id: id.into(),
            session_id: "session".into(),
            high_water_mark_event_id: None,
        }
    }

    #[tokio::test]
    async fn finished_timeline_readers_are_reaped_without_unsubscribing_a_peer() {
        let readers = TimelineReaders::default();
        let mut peer = readers
            .open(response("peer"), futures_util::stream::pending())
            .unwrap();
        for n in 0..32 {
            let mut finished = readers
                .open(response(&n.to_string()), futures_util::stream::empty())
                .unwrap();
            assert!(finished.stream.recv().await.is_err());
        }
        assert_eq!(readers.0.lock().unwrap().tasks.len(), 1);
        let request = EventUnsubscribeRequest {
            subscription_id: "peer".into(),
        };
        assert!(readers.unsubscribe(request.clone()).await.unsubscribed);
        assert!(peer.stream.recv().await.is_err());
        assert!(!readers.unsubscribe(request).await.unsubscribed);
        assert!(readers.0.lock().unwrap().tasks.is_empty());
    }

    #[tokio::test]
    async fn timeline_reader_shutdown_joins_clones_and_rejects_late_registration() {
        let readers = TimelineReaders::default();
        let other = readers.clone();
        let (first, second) = tokio::join!(
            async {
                readers
                    .open(response("first"), futures_util::stream::pending())
                    .unwrap()
            },
            async {
                other
                    .open(response("second"), futures_util::stream::pending())
                    .unwrap()
            }
        );
        let mut streams = [first, second];
        assert_eq!(readers.0.lock().unwrap().tasks.len(), 2);
        other.shutdown().await;
        assert!(readers.0.lock().unwrap().tasks.is_empty());
        for stream in &mut streams {
            assert!(stream.stream.recv().await.is_err());
        }
        assert!(readers
            .open(response("after shutdown"), futures_util::stream::pending())
            .is_err());
    }
}
