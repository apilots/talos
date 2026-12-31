//! Targeted remote pilot HTTP read methods, SSE timeline subscription with
//! cursor resumption/deduplication, and shared `ComputerConnectionRegistry`.

mod product;

use std::collections::{HashMap, HashSet, VecDeque};
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use futures_util::{Stream, StreamExt};
use serde::de::DeserializeOwned;
use talos_agent_api::{
    RecoverTimelineResponse, SessionHistoryResponse, TimelineSubscriptionMessage,
};
use talos_app_protocol::events::{SubscriptionTerminatedEvent, SubscriptionTerminatedReason};
use talos_error::{ErrorCode, TalosError};
use talos_types::computer_routes::{RouteFailureKind, RouteKind, RouteOperation};
use talos_types::{
    RecoverTimelineRequest, SessionHistoryRequest, SessionHistorySort, SubscribeTimelineRequest,
};
use tokio::sync::watch;
use tokio::time::Instant;

use self::product::ProductPayload;
use super::discovery::decode_envelope;
use super::selection::{
    ComputerConnectionManager, ComputerRouteConfig, ComputerScopeKey, SelectedRoute,
};
use super::sse::parse_sse_byte_stream;
use super::transport::{
    RemoteHttpResponse, RemotePlatformAdapter, RemoteRouteTransport, RouteError,
};

const MAX_SEEN_EVENT_IDS: usize = 4_096;

/// Shared registry keying one [`ComputerConnectionManager`] per `(issuer, account_id, computer_id)`.
#[derive(Default)]
pub struct ComputerConnectionRegistry {
    managers: Mutex<HashMap<ComputerScopeKey, Arc<ComputerConnectionManager>>>,
}

impl ComputerConnectionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Return a consumer handle bound to the shared manager for `config.scope_key()`.
    pub fn for_computer(
        &self,
        config: ComputerRouteConfig,
        transport: Arc<dyn RemoteRouteTransport>,
        platform: Arc<dyn RemotePlatformAdapter>,
    ) -> Result<ScopedComputerClient, RouteError> {
        let key = config.scope_key();
        let manager = {
            let mut managers = self.managers.lock().expect("registry lock");
            if let Some(existing) = managers.get(&key).filter(|manager| {
                manager.matches_enrollment(&config)
                    && Arc::ptr_eq(&manager.transport, &transport)
                    && Arc::ptr_eq(&manager.platform, &platform)
            }) {
                existing.clone()
            } else {
                // Account identity alone cannot establish continuity of the
                // credential, trusted host pins or the device signing key.
                if let Some(previous) = managers.remove(&key) {
                    previous.on_logout();
                }
                let created =
                    Arc::new(ComputerConnectionManager::new(config, transport, platform)?);
                managers.insert(key, created.clone());
                created
            }
        };
        Ok(ScopedComputerClient::new(manager))
    }

    /// Fence and remove all managers for the given `(issuer, account_id)` on logout.
    pub fn on_logout_account(&self, issuer: &str, account_id: &str) {
        let removed: Vec<Arc<ComputerConnectionManager>> = {
            let mut managers = self.managers.lock().expect("registry lock");
            let keys: Vec<ComputerScopeKey> = managers
                .keys()
                .filter(|k| k.issuer == issuer && k.account_id == account_id)
                .cloned()
                .collect();
            keys.into_iter()
                .filter_map(|k| managers.remove(&k))
                .collect()
        };
        for manager in removed {
            manager.on_logout();
        }
    }

    /// Notify all active managers of a local network/VPN/DNS/wake change.
    pub fn on_network_change(&self) {
        let managers: Vec<Arc<ComputerConnectionManager>> = self
            .managers
            .lock()
            .expect("registry lock")
            .values()
            .cloned()
            .collect();
        for manager in managers {
            manager.on_network_change();
        }
    }
}

/// Consumer handle referencing a shared [`ComputerConnectionManager`].
/// Dropping the last consumer closes local cached sessions without deleting any shared Tunnel.
pub struct ScopedComputerClient {
    manager: Arc<ComputerConnectionManager>,
}

impl ScopedComputerClient {
    pub fn new(manager: Arc<ComputerConnectionManager>) -> Self {
        manager.register_consumer();
        Self { manager }
    }

    /// `GET /v1/sessions/{sessionId}/history`
    pub async fn get_session_history(
        &self,
        request: SessionHistoryRequest,
    ) -> Result<SessionHistoryResponse, RouteError> {
        self.manager.get_session_history(request).await
    }

    /// `GET /v1/sessions/{sessionId}/timeline/recovery`
    pub async fn recover_timeline(
        &self,
        request: RecoverTimelineRequest,
    ) -> Result<RecoverTimelineResponse, RouteError> {
        self.manager.recover_timeline(request).await
    }

    /// `GET /v1/sessions/{sessionId}/events` (SSE with cursor resumption and fencing)
    pub async fn open_timeline_stream(
        &self,
        request: SubscribeTimelineRequest,
    ) -> Result<RemoteTimelineSubscription, RouteError> {
        self.manager.open_timeline_stream(request).await
    }

    /// Explicitly reject any operation outside the restricted v1 pilot allowlist.
    pub fn reject_unsupported_operation(&self, operation_name: &str) -> RouteError {
        self.manager.reject_unsupported_operation(operation_name)
    }
}

impl Drop for ScopedComputerClient {
    fn drop(&mut self) {
        self.manager.release_consumer();
    }
}

/// Fenced, cursor-tracking, deduplicating SSE subscription over Native, Direct, or Tunnel.
pub struct RemoteTimelineSubscription {
    route_kind: RouteKind,
    request: SubscribeTimelineRequest,
    committed_cursor: Option<String>,
    seen_ids: HashSet<String>,
    seen_order: VecDeque<String>,
    stream: Pin<Box<dyn Stream<Item = TimelineSubscriptionMessage> + Send + 'static>>,
    lifecycle_rx: watch::Receiver<u64>,
    expected_lifecycle: u64,
    network_rx: Option<watch::Receiver<u64>>,
    expected_network: u64,
    terminated: bool,
}

impl RemoteTimelineSubscription {
    pub fn route_kind(&self) -> RouteKind {
        self.route_kind
    }

    pub fn committed_cursor(&self) -> Option<&str> {
        self.committed_cursor.as_deref()
    }

    /// Receive the next deduplicated timeline message, or terminate immediately
    /// if fenced by logout/disposal (or network change on Direct).
    pub async fn next_message(&mut self) -> Option<TimelineSubscriptionMessage> {
        if self.terminated {
            return None;
        }
        loop {
            if *self.lifecycle_rx.borrow() != self.expected_lifecycle {
                self.terminated = true;
                return Some(fenced_termination(
                    ErrorCode::PermissionDenied,
                    "Timeline stream terminated by logout or target change.",
                ));
            }
            if let Some(net_rx) = &self.network_rx {
                if *net_rx.borrow() != self.expected_network {
                    self.terminated = true;
                    return Some(fenced_termination(
                        ErrorCode::ServiceUnavailable,
                        "Direct timeline stream terminated by network change.",
                    ));
                }
            }

            let next = tokio::select! {
                biased;
                _ = self.lifecycle_rx.changed() => {
                    self.terminated = true;
                    return Some(fenced_termination(
                        ErrorCode::PermissionDenied,
                        "Timeline stream terminated by logout or target change.",
                    ));
                }
                _ = wait_network_change(&mut self.network_rx) => {
                    self.terminated = true;
                    return Some(fenced_termination(
                        ErrorCode::ServiceUnavailable,
                        "Direct timeline stream terminated by network change.",
                    ));
                }
                item = self.stream.next() => item,
            };

            match next {
                Some(TimelineSubscriptionMessage::Event(event)) => {
                    if !self.record_event_id(&event.event_id) {
                        continue;
                    }
                    self.committed_cursor = Some(event.event_id.clone());
                    return Some(TimelineSubscriptionMessage::Event(event));
                }
                Some(TimelineSubscriptionMessage::Closed(closed)) => {
                    self.terminated = true;
                    return Some(TimelineSubscriptionMessage::Closed(closed));
                }
                Some(other) => return Some(other),
                None => {
                    self.terminated = true;
                    return None;
                }
            }
        }
    }

    /// Reauthorize and resume the SSE stream from the last committed cursor,
    /// preserving seen event deduplication.
    pub async fn resume(
        &self,
        manager: &ComputerConnectionManager,
    ) -> Result<RemoteTimelineSubscription, RouteError> {
        let mut resumed_request = self.request.clone();
        if let Some(cursor) = &self.committed_cursor {
            resumed_request.since_event_id = Some(cursor.clone());
        }
        let mut sub = manager.open_timeline_stream(resumed_request).await?;
        sub.seen_ids = self.seen_ids.clone();
        sub.seen_order = self.seen_order.clone();
        sub.committed_cursor = self.committed_cursor.clone();
        Ok(sub)
    }

    fn record_event_id(&mut self, event_id: &str) -> bool {
        if event_id.is_empty() {
            return true;
        }
        if !self.seen_ids.insert(event_id.to_string()) {
            return false;
        }
        self.seen_order.push_back(event_id.to_string());
        if self.seen_order.len() > MAX_SEEN_EVENT_IDS {
            if let Some(oldest) = self.seen_order.pop_front() {
                self.seen_ids.remove(&oldest);
            }
        }
        true
    }
}

async fn wait_network_change(rx: &mut Option<watch::Receiver<u64>>) {
    match rx {
        Some(rx) => {
            let _ = rx.changed().await;
        }
        None => std::future::pending::<()>().await,
    }
}

fn fenced_termination(code: ErrorCode, message: &str) -> TimelineSubscriptionMessage {
    TimelineSubscriptionMessage::Closed(Box::new(SubscriptionTerminatedEvent {
        reason: SubscriptionTerminatedReason::Interrupted,
        message: message.to_string(),
        error: Some(TalosError::new(code, message).to_api_error()),
    }))
}

impl ComputerConnectionManager {
    /// Explicitly reject any operation outside the restricted v1 pilot allowlist.
    /// Never reclassifies an unsupported operation as a connectivity failure.
    pub fn reject_unsupported_operation(&self, operation_name: &str) -> RouteError {
        RouteError::new(
            RouteFailureKind::OperationNotAllowed,
            format!(
                "Operation '{operation_name}' is not allowed on the restricted v1 pilot route."
            ),
        )
    }

    pub async fn get_session(
        &self,
        request: talos_types::SessionGetRequest,
    ) -> Result<talos_types::SessionGetResponse, RouteError> {
        let id = &request.session_id;
        validate_session_id(id)?;
        let query = if request.passive { "?passive=true" } else { "" };
        self.execute_pilot_get(
            RouteOperation::SessionDetailRead,
            id,
            Instant::now() + self.operation_timeout(),
            |origin| Ok(format!("{origin}/v1/sessions/{id}{query}")),
        )
        .await
    }

    pub async fn get_active_turn(
        &self,
        request: talos_types::SessionActiveTurnRequest,
    ) -> Result<talos_agent_api::SessionActiveTurnResponse, RouteError> {
        let id = &request.session_id;
        validate_session_id(id)?;
        self.execute_pilot_get(
            RouteOperation::SessionActiveTurnRead,
            id,
            Instant::now() + self.operation_timeout(),
            |origin| Ok(format!("{origin}/v1/sessions/{id}/active-turn")),
        )
        .await
    }

    pub async fn list_message_queue(
        &self,
        request: talos_types::MessageQueueListRequest,
    ) -> Result<talos_types::MessageQueue, RouteError> {
        let id = &request.session_id;
        validate_session_id(id)?;
        self.execute_pilot_get(
            RouteOperation::SessionQueueRead,
            id,
            Instant::now() + self.operation_timeout(),
            |origin| Ok(format!("{origin}/v1/sessions/{id}/message-queue")),
        )
        .await
    }

    /// Pilot read 1: `GET /v1/sessions/{sessionId}/history`
    pub async fn get_session_history(
        &self,
        request: SessionHistoryRequest,
    ) -> Result<SessionHistoryResponse, RouteError> {
        validate_session_id(&request.session_id)?;
        let deadline = Instant::now() + self.operation_timeout();
        self.execute_pilot_get(
            RouteOperation::SessionHistoryRead,
            &request.session_id,
            deadline,
            |origin| build_history_url(origin, &request),
        )
        .await
    }

    /// Pilot read 2: `GET /v1/sessions/{sessionId}/timeline/recovery`
    pub async fn recover_timeline(
        &self,
        request: RecoverTimelineRequest,
    ) -> Result<RecoverTimelineResponse, RouteError> {
        validate_session_id(&request.session_id)?;
        let deadline = Instant::now() + self.operation_timeout();
        self.execute_pilot_get(
            RouteOperation::SessionTimelineRecoveryRead,
            &request.session_id,
            deadline,
            |origin| build_recovery_url(origin, &request),
        )
        .await
    }

    /// Pilot read 3: `GET /v1/sessions/{sessionId}/events` (SSE)
    pub async fn open_timeline_stream(
        &self,
        request: SubscribeTimelineRequest,
    ) -> Result<RemoteTimelineSubscription, RouteError> {
        validate_session_id(&request.session_id)?;
        let deadline = Instant::now() + self.operation_timeout();
        let route = self
            .select_route(
                RouteOperation::SessionEventsSubscribe,
                &request.session_id,
                deadline,
            )
            .await?;
        let attempt = self.open_sse_on_route(&route, &request, deadline).await;
        match attempt {
            Ok(sub) => Ok(sub),
            Err(err)
                if is_pre_dispatch_direct_reachability_loss(err.kind)
                    && route.route_kind() == RouteKind::Direct =>
            {
                if let SelectedRoute::Alternate(session) = &route {
                    self.invalidate_direct_binding(session);
                }
                let public_route = self
                    .select_public_route_only(
                        RouteOperation::SessionEventsSubscribe,
                        &request.session_id,
                        deadline,
                    )
                    .await?;
                self.open_sse_on_route(&public_route, &request, deadline)
                    .await
            }
            Err(err) => Err(err),
        }
    }

    async fn execute_pilot_get<T, F>(
        &self,
        operation: RouteOperation,
        session_id: &str,
        deadline: Instant,
        build_url: F,
    ) -> Result<T, RouteError>
    where
        T: DeserializeOwned,
        F: Fn(&str) -> Result<String, RouteError>,
    {
        let route = self.select_route(operation, session_id, deadline).await?;
        match self
            .send_get_on_route(&route, operation, session_id, &build_url, deadline)
            .await
        {
            Ok(value) => Ok(value),
            Err(err)
                if is_pre_dispatch_direct_reachability_loss(err.kind)
                    && route.route_kind() == RouteKind::Direct =>
            {
                if let SelectedRoute::Alternate(session) = &route {
                    self.invalidate_direct_binding(session);
                }
                let public_route = self
                    .select_public_route_only(operation, session_id, deadline)
                    .await?;
                self.send_get_on_route(&public_route, operation, session_id, &build_url, deadline)
                    .await
            }
            Err(err) => Err(err),
        }
    }

    async fn send_get_on_route<T, F>(
        &self,
        route: &SelectedRoute,
        operation: RouteOperation,
        target_session_id: &str,
        build_url: &F,
        deadline: Instant,
    ) -> Result<T, RouteError>
    where
        T: DeserializeOwned,
        F: Fn(&str) -> Result<String, RouteError>,
    {
        let (http_request, lifecycle_gen, route_kind) = self
            .build_product_request(
                route,
                operation,
                target_session_id,
                build_url,
                deadline,
                ProductPayload::default(),
            )
            .await?;
        let response = self.transport.send_json(http_request).await?;
        self.ensure_active(lifecycle_gen)?;
        decode_envelope(
            &response,
            RouteFailureKind::AmbiguousPlatformError,
            Some(route_kind),
        )
    }

    async fn open_sse_on_route(
        &self,
        route: &SelectedRoute,
        request: &SubscribeTimelineRequest,
        deadline: Instant,
    ) -> Result<RemoteTimelineSubscription, RouteError> {
        let (http_request, lifecycle_gen, route_kind) = self
            .build_product_request(
                route,
                RouteOperation::SessionEventsSubscribe,
                &request.session_id,
                &|origin| build_events_url(origin, request),
                deadline,
                ProductPayload::default(),
            )
            .await?;
        let network_gen = self.network_generation();
        let response = self.transport.open_sse(http_request).await?;
        self.ensure_active(lifecycle_gen)?;
        if !(200..300).contains(&response.status) {
            let synthetic = RemoteHttpResponse {
                status: response.status,
                headers: response.headers,
                body: response.error_body.unwrap_or_default(),
            };
            let err: Result<serde_json::Value, RouteError> = decode_envelope(
                &synthetic,
                RouteFailureKind::AmbiguousPlatformError,
                Some(route_kind),
            );
            return Err(err.err().unwrap_or_else(|| {
                RouteError::new(
                    RouteFailureKind::AmbiguousPlatformError,
                    format!("Remote SSE rejected with status {}.", synthetic.status),
                )
                .with_route_kind(route_kind)
            }));
        }

        let parsed_stream = parse_sse_byte_stream(response.stream);
        let network_rx = if route_kind == RouteKind::Direct {
            Some(self.subscribe_network())
        } else {
            None
        };
        Ok(RemoteTimelineSubscription {
            route_kind,
            request: request.clone(),
            committed_cursor: request.since_event_id.clone(),
            seen_ids: HashSet::new(),
            seen_order: VecDeque::new(),
            stream: Box::pin(parsed_stream),
            lifecycle_rx: self.subscribe_lifecycle(),
            expected_lifecycle: lifecycle_gen,
            network_rx,
            expected_network: network_gen,
            terminated: false,
        })
    }
}

fn is_pre_dispatch_direct_reachability_loss(kind: RouteFailureKind) -> bool {
    matches!(
        kind,
        RouteFailureKind::TransportLostBeforeDispatch
            | RouteFailureKind::ConnectionRefused
            | RouteFailureKind::NoLocalRoute
            | RouteFailureKind::ReachabilityTimeout
    )
}

fn validate_session_id(session_id: &str) -> Result<(), RouteError> {
    if session_id.is_empty()
        || session_id.len() > 128
        || matches!(session_id, "." | "..")
        || !session_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(RouteError::new(
            RouteFailureKind::MalformedDiscovery,
            "Invalid or ambiguous session ID for remote route.",
        ));
    }
    Ok(())
}

fn build_history_url(origin: &str, request: &SessionHistoryRequest) -> Result<String, RouteError> {
    let mut url = reqwest::Url::parse(origin).map_err(|_| {
        RouteError::new(
            RouteFailureKind::OriginOrPeerMismatch,
            "Invalid route origin URL.",
        )
    })?;
    url.path_segments_mut()
        .map_err(|_| {
            RouteError::new(
                RouteFailureKind::OriginOrPeerMismatch,
                "Invalid route origin URL.",
            )
        })?
        .pop_if_empty()
        .push("v1")
        .push("sessions")
        .push(&request.session_id)
        .push("history");
    {
        let mut query = url.query_pairs_mut();
        if request.passive {
            query.append_pair("passive", "true");
        }
        if let Some(sort) = request.sort {
            let value = match sort {
                SessionHistorySort::Asc => "asc",
                SessionHistorySort::Desc => "desc",
            };
            query.append_pair("sort", value);
        }
        if let Some(cursor) = &request.cursor {
            query.append_pair("cursor", cursor);
        }
        if let Some(limit) = request.limit {
            query.append_pair("limit", &limit.to_string());
        }
    }
    if url.query().is_some_and(str::is_empty) {
        url.set_query(None);
    }
    Ok(url.into())
}

fn build_recovery_url(
    origin: &str,
    request: &RecoverTimelineRequest,
) -> Result<String, RouteError> {
    let mut url = reqwest::Url::parse(origin).map_err(|_| {
        RouteError::new(
            RouteFailureKind::OriginOrPeerMismatch,
            "Invalid route origin URL.",
        )
    })?;
    url.path_segments_mut()
        .map_err(|_| {
            RouteError::new(
                RouteFailureKind::OriginOrPeerMismatch,
                "Invalid route origin URL.",
            )
        })?
        .pop_if_empty()
        .push("v1")
        .push("sessions")
        .push(&request.session_id)
        .push("timeline")
        .push("recovery");
    {
        let mut query = url.query_pairs_mut();
        if let Some(cursor) = &request.after_event_id {
            query.append_pair("after_event_id", cursor);
        }
        if let Some(limit) = request.replay_limit {
            query.append_pair("limit", &limit.to_string());
        }
    }
    if url.query().is_some_and(str::is_empty) {
        url.set_query(None);
    }
    Ok(url.into())
}

fn build_events_url(
    origin: &str,
    request: &SubscribeTimelineRequest,
) -> Result<String, RouteError> {
    let mut url = reqwest::Url::parse(origin).map_err(|_| {
        RouteError::new(
            RouteFailureKind::OriginOrPeerMismatch,
            "Invalid route origin URL.",
        )
    })?;
    url.path_segments_mut()
        .map_err(|_| {
            RouteError::new(
                RouteFailureKind::OriginOrPeerMismatch,
                "Invalid route origin URL.",
            )
        })?
        .pop_if_empty()
        .push("v1")
        .push("sessions")
        .push(&request.session_id)
        .push("events");
    {
        let mut query = url.query_pairs_mut();
        if let Some(cursor) = &request.since_event_id {
            query.append_pair("after_event_id", cursor);
        }
        if let Some(turn_id) = &request.turn_id {
            query.append_pair("turn_id", turn_id);
        }
        if let Some(close) = request.close_on_terminal {
            query.append_pair("close_on_terminal", if close { "true" } else { "false" });
        }
        if let Some(limit) = request.replay_limit {
            query.append_pair("limit", &limit.to_string());
        }
        if let Some(close_when_idle) = request.close_when_idle {
            query.append_pair(
                "close_when_idle",
                if close_when_idle { "true" } else { "false" },
            );
        }
    }
    if url.query().is_some_and(str::is_empty) {
        url.set_query(None);
    }
    Ok(url.into())
}
