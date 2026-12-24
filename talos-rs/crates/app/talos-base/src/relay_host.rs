//! Outbound product relay adapter. The existing HTTP router remains the API owner.
mod request;
mod state;

use crate::connections_session::{ConnectionLeaseUpdate, RelayTlsTrust};
use axum::Router;
use futures_util::{SinkExt, StreamExt};
use reqwest_websocket::{Message, RequestBuilderExt};
use state::Connection;
use std::{
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};
use talos_app_protocol::relay::{
    validate_host_ready, HostToRelay, RelayHandshakePolicy, RelayToHost, RELAY_MAX_FRAME_BYTES,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::ConnectionAuth;
use tokio::{sync::watch, task::JoinHandle};

pub struct RelayHostMediaChannel {
    pub tx: tokio::sync::mpsc::Sender<Vec<u8>>,
    pub rx: tokio::sync::mpsc::Receiver<TalosResult<axum::body::Bytes>>,
    pub cancel: tokio_util::sync::CancellationToken,
    ready: Option<tokio::sync::oneshot::Sender<()>>,
}

impl RelayHostMediaChannel {
    pub(crate) fn new(
        tx: tokio::sync::mpsc::Sender<Vec<u8>>,
        rx: tokio::sync::mpsc::Receiver<TalosResult<axum::body::Bytes>>,
        cancel: tokio_util::sync::CancellationToken,
        ready: tokio::sync::oneshot::Sender<()>,
    ) -> Self {
        Self {
            tx,
            rx,
            cancel,
            ready: Some(ready),
        }
    }

    /// Signal that ticket & admission checks succeeded and the host is ready to stream media.
    pub fn accept(&mut self) {
        if let Some(ready) = self.ready.take() {
            let _ = ready.send(());
        }
    }
}

pub type RelayMediaHandler = Arc<
    dyn Fn(
            talos_app_protocol::relay::RelayMediaOpen,
            RelayHostMediaChannel,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = TalosResult<()>> + Send>>
        + Send
        + Sync,
>;

/// Bridge inbound Relay media streams to the local `TalosService` desktop ticket consumer.
pub fn desktop_media_handler(service: Arc<talos_service::TalosService>) -> RelayMediaHandler {
    Arc::new(move |open, mut channel| {
        let service = service.clone();
        Box::pin(async move {
            if open.kind != talos_app_protocol::relay::RelayMediaKind::Desktop {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Unsupported relay media kind.",
                ));
            }
            let identity = open.identity.0;
            if identity.auth_disabled
                || identity.access_token.is_some()
                || identity.user_id.trim().is_empty()
            {
                return Err(TalosError::new(
                    ErrorCode::PermissionDenied,
                    "Desktop media identity is invalid.",
                ));
            }
            let actor = talos_service::Actor::regular(identity.user_id)
                .with_username(identity.username)
                .with_role(identity.role)
                .with_user_type(identity.user_type)
                .with_request_origin(talos_auth::ProductRequestOrigin::RelayDelegated);
            let mut transport = service
                .consume_desktop_ticket(&actor, open.ticket, Some(open.media_stream_id.as_str()))
                .await?;
            // Ticket and live desktop admission succeeded; notify Connections that streaming is ready.
            channel.accept();
            let result = async {
                loop {
                    tokio::select! {
                        biased;
                        _ = transport.stopped.cancelled() => break,
                        _ = channel.cancel.cancelled() => break,
                        incoming = channel.rx.recv() => {
                            let Some(incoming) = incoming else { break; };
                            let bytes = incoming?.to_vec();
                            if bytes.is_empty() || bytes.len() > 64 * 1024 {
                                return Err(TalosError::new(
                                    ErrorCode::PermissionDenied,
                                    "Desktop media frame size is invalid.",
                                ));
                            }
                            tokio::time::timeout(
                                Duration::from_secs(2),
                                transport.outgoing.send(bytes),
                            )
                            .await
                            .map_err(|error| {
                                TalosError::from_source(
                                    ErrorCode::Timeout,
                                    "Desktop viewer input exceeded bounded queue.",
                                    error,
                                )
                            })?
                            .map_err(|_| {
                                TalosError::new(
                                    ErrorCode::ServiceUnavailable,
                                    "Desktop media stream closed.",
                                )
                            })?;
                        }
                        outgoing = transport.incoming.recv() => {
                            let Some(outgoing) = outgoing else { break; };
                            let bytes = outgoing?;
                            if bytes.is_empty() || bytes.len() > 64 * 1024 {
                                return Err(TalosError::new(
                                    ErrorCode::InvalidRequest,
                                    "Desktop host frame size is invalid.",
                                ));
                            }
                            tokio::time::timeout(
                                Duration::from_secs(2),
                                channel.tx.send(bytes),
                            )
                            .await
                            .map_err(|error| {
                                TalosError::from_source(
                                    ErrorCode::Timeout,
                                    "Desktop relay consumer exceeded bounded queue.",
                                    error,
                                )
                            })?
                            .map_err(|_| {
                                TalosError::new(
                                    ErrorCode::ServiceUnavailable,
                                    "Desktop relay transport closed.",
                                )
                            })?;
                        }
                    }
                }
                Ok::<_, TalosError>(())
            }
            .await;
            transport.stopped.cancel();
            result
        })
    })
}

#[derive(Clone)]
struct HostDispatch {
    router: Router,
    media: Option<RelayMediaHandler>,
}

/// Reconnect delivery independently of the local execution runtime and its admitted turns.
/// Lease changes invalidate only this transport and its open HTTP streams.
#[cfg(test)]
pub(crate) fn spawn(
    endpoint: String,
    trust: RelayTlsTrust,
    leases: watch::Receiver<Option<ConnectionLeaseUpdate>>,
    router: Router,
    stop: tokio_util::sync::CancellationToken,
) -> JoinHandle<()> {
    spawn_with_media(endpoint, trust, leases, router, None, stop)
}

/// Reconnect delivery independently of the local execution runtime and its admitted turns.
/// Lease changes invalidate only this transport and its open HTTP and media streams.
pub fn spawn_with_media(
    endpoint: String,
    trust: RelayTlsTrust,
    leases: watch::Receiver<Option<ConnectionLeaseUpdate>>,
    router: Router,
    media: Option<RelayMediaHandler>,
    stop: tokio_util::sync::CancellationToken,
) -> JoinHandle<()> {
    spawn_with_policy(
        endpoint,
        trust,
        leases,
        router,
        media,
        RelayHandshakePolicy::default(),
        None,
        stop,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_with_policy(
    endpoint: String,
    trust: RelayTlsTrust,
    mut leases: watch::Receiver<Option<ConnectionLeaseUpdate>>,
    router: Router,
    media: Option<RelayMediaHandler>,
    policy: RelayHandshakePolicy,
    failure_tx: Option<watch::Sender<Option<talos_error::ApiError>>>,
    stop: tokio_util::sync::CancellationToken,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let result = client(&trust);
        let http = match result {
            Ok(value) => value,
            Err(error) => {
                talos_logging::report_error(&error);
                if let Some(tx) = &failure_tx {
                    tx.send_replace(Some(error.to_api_error()));
                }
                return;
            }
        };
        let endpoint = match product_endpoint(&endpoint) {
            Ok(endpoint) => endpoint,
            Err(error) => {
                talos_logging::report_error(&error);
                if let Some(tx) = &failure_tx {
                    tx.send_replace(Some(error.to_api_error()));
                }
                return;
            }
        };
        loop {
            if stop.is_cancelled() {
                break;
            }
            let lease = leases.borrow_and_update().clone();
            let Some((lease, mut deadline)) = lease.and_then(|lease| {
                lease_deadline(lease.lease_expires_at).map(|deadline| (lease, deadline))
            }) else {
                tokio::select! {
                    _ = stop.cancelled() => break,
                    changed = leases.changed() => {
                        if changed.is_err() {
                            break;
                        }
                    }
                }
                continue;
            };
            let (connection, receivers) =
                Connection::new(lease.owner_user_id.clone(), lease.auth.node_id.clone());
            let _lifetime = ConnectionLifetime(connection.cancel.clone());
            let host_id = lease.auth.node_id.clone();
            let session = connected(
                &http,
                &endpoint,
                lease.auth.clone(),
                &host_id,
                &policy,
                HostDispatch {
                    router: router.clone(),
                    media: media.clone(),
                },
                connection.clone(),
                receivers,
            );
            tokio::pin!(session);
            let mut fatal_protocol_mismatch = false;
            loop {
                tokio::select! {
                    _ = stop.cancelled() => break,
                    changed = leases.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        let current = leases.borrow_and_update().clone();
                        if let Some(next_deadline) = current
                            .filter(|current| {
                                current.auth.node_id == lease.auth.node_id
                                    && current.auth.token == lease.auth.token
                                    && current.owner_user_id == lease.owner_user_id
                            })
                            .and_then(|current| lease_deadline(current.lease_expires_at))
                        {
                            deadline = next_deadline;
                        } else {
                            break;
                        }
                    },
                    _ = tokio::time::sleep_until(deadline) => break,
                    result = &mut session => {
                        match result {
                            Ok(()) => {}
                            Err(ConnectError::Fatal(error)) => {
                                talos_logging::report_error(&error);
                                if let Some(tx) = &failure_tx {
                                    tx.send_replace(Some(error.to_api_error()));
                                }
                                fatal_protocol_mismatch = true;
                            }
                            Err(ConnectError::Retryable(error)) => {
                                talos_logging::report_error(&error);
                            }
                        }
                        break;
                    },
                }
            }
            connection.fail_all().await;
            if fatal_protocol_mismatch {
                break;
            }
            tokio::select! {
                _ = stop.cancelled() => break,
                changed = leases.changed() => if changed.is_err() { break },
                _ = tokio::time::sleep(Duration::from_secs(1)) => {},
            }
        }
    })
}

fn lease_deadline(lease_expires_at: i64) -> Option<tokio::time::Instant> {
    let remaining = lease_expires_at.checked_sub(chrono::Utc::now().timestamp())?;
    if remaining <= 0 {
        return None;
    }
    Some(tokio::time::Instant::now() + Duration::from_secs(remaining as u64))
}

fn client(trust: &RelayTlsTrust) -> TalosResult<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .http1_only()
        .connect_timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none());
    if let Some(pem) = trust.ca_pem() {
        let certificates =
            reqwest::Certificate::from_pem_bundle(pem.as_bytes()).map_err(|error| {
                TalosError::from_source(
                    ErrorCode::InvalidRequest,
                    "Product relay CA is invalid.",
                    error,
                )
            })?;
        if certificates.is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Product relay CA contains no certificates.",
            ));
        }
        builder = builder.tls_built_in_root_certs(false);
        for certificate in certificates {
            builder = builder.add_root_certificate(certificate);
        }
    }
    builder
        .build()
        .map_err(|error| TalosError::internal_with_source("Configure product relay TLS.", error))
}
enum ConnectError {
    Fatal(TalosError),
    Retryable(TalosError),
}

#[allow(clippy::too_many_arguments)]
async fn connected(
    http: &reqwest::Client,
    endpoint: &str,
    auth: ConnectionAuth,
    host_id: &str,
    policy: &RelayHandshakePolicy,
    dispatch: HostDispatch,
    connection: Arc<Connection>,
    mut receivers: state::Receivers,
) -> Result<(), ConnectError> {
    let mut socket = tokio::time::timeout(Duration::from_secs(10), async {
        http.get(endpoint)
            .upgrade()
            .web_socket_config(
                tungstenite::protocol::WebSocketConfig::default()
                    .max_message_size(Some(RELAY_MAX_FRAME_BYTES))
                    .max_frame_size(Some(RELAY_MAX_FRAME_BYTES)),
            )
            .send()
            .await?
            .into_websocket()
            .await
    })
    .await
    .map_err(|error| {
        ConnectError::Retryable(TalosError::from_source(
            ErrorCode::Timeout,
            "Product relay handshake timed out.",
            error,
        ))
    })?
    .map_err(|error| ConnectError::Retryable(socket_error(error)))?;
    let hello_payload = serde_json::to_string(&HostToRelay::hello_with_policy(
        host_id, auth, policy,
    ))
    .map_err(|error| {
        ConnectError::Fatal(TalosError::internal_with_source(
            "Encode product relay authentication.",
            error,
        ))
    })?;
    socket
        .send(Message::Text(hello_payload))
        .await
        .map_err(|error| ConnectError::Retryable(socket_error(error)))?;
    let first = tokio::time::timeout(Duration::from_secs(10), socket.next())
        .await
        .map_err(|error| {
            ConnectError::Retryable(TalosError::from_source(
                ErrorCode::Timeout,
                "Product relay readiness timed out.",
                error,
            ))
        })?
        .ok_or_else(|| ConnectError::Retryable(state::unavailable()))?
        .map_err(|error| ConnectError::Retryable(socket_error(error)))?;
    match decode(first).map_err(ConnectError::Fatal)? {
        Some(RelayToHost::Ready {
            version,
            agreed_capabilities,
        }) => {
            let negotiated = validate_host_ready(policy, version, &agreed_capabilities)
                .map_err(ConnectError::Fatal)?;
            connection.set_agreed_capabilities(negotiated.agreed_capabilities);
        }
        Some(RelayToHost::Error { error }) => {
            let err: TalosError = error.into();
            if err.is_code(ErrorCode::InvalidRequest) || err.is_code(ErrorCode::PermissionDenied) {
                return Err(ConnectError::Fatal(err));
            }
            return Err(ConnectError::Retryable(err));
        }
        _ => {
            return Err(ConnectError::Fatal(invalid(
                "Product relay readiness is required.",
            )))
        }
    }
    let (mut sink, mut source) = socket.split();
    let received_pong = AtomicU64::new(0);
    let pong_ready = tokio::sync::Notify::new();
    let writer = async {
        let mut position = 0;
        let mut nonce = 0_u64;
        let mut pending_probe = None;
        let mut interval = tokio::time::interval_at(
            tokio::time::Instant::now() + Duration::from_secs(15),
            Duration::from_secs(15),
        );
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            let deadline =
                pending_probe.map_or_else(tokio::time::Instant::now, |(_, deadline)| deadline);
            let frame = tokio::select! {
                biased;
                _=pong_ready.notified()=>{if pending_probe.is_some_and(|(nonce,_)|received_pong.load(Ordering::Acquire)==nonce){pending_probe=None;}continue;},
                _=tokio::time::sleep_until(deadline),if pending_probe.is_some()=>return Err(TalosError::new(ErrorCode::Timeout,"Product relay liveness timed out.")),
                _=interval.tick(),if pending_probe.is_none()=>{
                    nonce=nonce.checked_add(1).ok_or_else(state::unavailable)?;
                    tokio::time::timeout(Duration::from_secs(30),sink.send(Message::Ping(nonce.to_be_bytes().to_vec().into()))).await.map_err(|error|TalosError::from_source(ErrorCode::Timeout,"Product relay write timed out.",error))?.map_err(socket_error)?;
                    pending_probe=Some((nonce,tokio::time::Instant::now()+Duration::from_secs(30)));continue;
                },
                frame=receivers.next(&mut position)=>frame.ok_or_else(state::unavailable)?,
            };
            let bytes = serde_json::to_string(&frame).map_err(|error| {
                TalosError::internal_with_source("Encode product relay frame.", error)
            })?;
            if bytes.len() > RELAY_MAX_FRAME_BYTES {
                return Err(invalid("Product relay frame exceeds its limit."));
            }
            tokio::time::timeout(Duration::from_secs(30), sink.send(Message::Text(bytes)))
                .await
                .map_err(|error| {
                    TalosError::from_source(
                        ErrorCode::Timeout,
                        "Product relay write timed out.",
                        error,
                    )
                })?
                .map_err(socket_error)?;
        }
    };
    let reader = async {
        while let Some(frame) = source.next().await {
            let frame = frame.map_err(socket_error)?;
            if let Message::Pong(bytes) = &frame {
                if let Ok(bytes) = <[u8; 8]>::try_from(bytes.as_ref()) {
                    received_pong.store(u64::from_be_bytes(bytes), Ordering::Release);
                    pong_ready.notify_one();
                }
            }
            if matches!(frame, Message::Close { .. }) {
                return Ok(());
            }
            if let Some(frame) = decode(frame)? {
                request::dispatch(
                    &connection,
                    &dispatch.router,
                    dispatch.media.as_ref(),
                    frame,
                )
                .await?;
            }
        }
        Ok(())
    };
    tokio::select! {
        _ = connection.cancel.cancelled() => Ok(()),
        r = writer => r.map_err(ConnectError::Retryable),
        r = reader => r.map_err(ConnectError::Retryable),
    }
}
fn decode(message: Message) -> TalosResult<Option<RelayToHost>> {
    let bytes = match message {
        Message::Text(value) => value.into_bytes(),
        Message::Binary(value) => value.to_vec(),
        Message::Ping(_) | Message::Pong(_) | Message::Close { .. } => return Ok(None),
    };
    if bytes.len() > RELAY_MAX_FRAME_BYTES {
        return Err(invalid("Product relay frame exceeds its limit."));
    }
    let frame: RelayToHost = serde_json::from_slice(&bytes).map_err(|error| {
        TalosError::from_source(
            ErrorCode::InvalidRequest,
            "Invalid product relay frame.",
            error,
        )
    })?;
    frame.validate()?;
    Ok(Some(frame))
}
fn socket_error(error: reqwest_websocket::Error) -> TalosError {
    TalosError::from_source(
        ErrorCode::ServiceUnavailable,
        "Product relay transport is unavailable.",
        error,
    )
}
fn invalid(message: &'static str) -> TalosError {
    TalosError::new(ErrorCode::InvalidRequest, message)
}

struct ConnectionLifetime(tokio_util::sync::CancellationToken);
impl Drop for ConnectionLifetime {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

#[cfg(test)]
mod tests;

fn product_endpoint(endpoint: &str) -> TalosResult<String> {
    let endpoint = reqwest::Url::parse(endpoint).map_err(|error| {
        TalosError::from_source(
            ErrorCode::InvalidRequest,
            "Product relay endpoint is invalid.",
            error,
        )
    })?;
    let loopback = endpoint.host_str().is_some_and(|host| {
        host == "localhost"
            || host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    });
    if !(endpoint.scheme() == "https" || (endpoint.scheme() == "http" && loopback))
        || !endpoint.username().is_empty()
        || endpoint.password().is_some()
        || endpoint.query().is_some()
        || endpoint.fragment().is_some()
    {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Product relay requires HTTPS, except for explicit local loopback development.",
        ));
    }
    Ok(format!(
        "{}/talos/product/connect",
        endpoint.as_str().trim_end_matches('/')
    ))
}
