//! Maintain the outgoing Relay socket for the current Computer lease.
use crate::connections_session::{ConnectionLeaseUpdate, RelayTlsTrust};
use crate::connector_supervisor::negotiation::{
    native_wss_allowed, negotiate_and_pin_capabilities, validated_origin, PinnedCapabilityGuard,
};
use axum::Router;
use futures_util::{SinkExt, StreamExt};
use reqwest_websocket::{Message, RequestBuilderExt};
use std::{
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};
use talos_app_protocol::relay::{
    HostToRelay, RelayToHost, RELAY_CODEC_HEADER, RELAY_COMPACT_CODEC, RELAY_MAX_FRAME_BYTES,
    RELAY_VERSION,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_gateway_http::relay::{Connection, Receivers, RelayMediaHandler};
use talos_types::ConnectionAuth;
use tokio::{sync::watch, task::JoinHandle};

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
    spawn_with_failures(endpoint, trust, leases, router, media, None, stop)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_with_failures(
    endpoint: String,
    trust: RelayTlsTrust,
    leases: watch::Receiver<Option<ConnectionLeaseUpdate>>,
    router: Router,
    media: Option<RelayMediaHandler>,
    failure_tx: Option<watch::Sender<Option<talos_error::ApiError>>>,
    stop: tokio_util::sync::CancellationToken,
) -> JoinHandle<()> {
    spawn_with_failures_and_pilot_guard(
        endpoint, trust, leases, router, media, failure_tx, None, stop,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_with_failures_and_pilot_guard(
    endpoint: String,
    trust: RelayTlsTrust,
    mut leases: watch::Receiver<Option<ConnectionLeaseUpdate>>,
    router: Router,
    media: Option<RelayMediaHandler>,
    failure_tx: Option<watch::Sender<Option<talos_error::ApiError>>>,
    pilot_guard: Option<PinnedCapabilityGuard>,
    stop: tokio_util::sync::CancellationToken,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let result = tokio::select! {
            _ = stop.cancelled() => return,
            result = build_client(trust.clone()) => result,
        };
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
        let base_origin = match validated_origin(&endpoint) {
            Ok(origin) => origin,
            Err(error) => {
                talos_logging::report_error(&error);
                if let Some(tx) = &failure_tx {
                    tx.send_replace(Some(error.to_api_error()));
                }
                return;
            }
        };
        let endpoint = match product_endpoint(&base_origin) {
            Ok(endpoint) => endpoint,
            Err(error) => {
                talos_logging::report_error(&error);
                if let Some(tx) = &failure_tx {
                    tx.send_replace(Some(error.to_api_error()));
                }
                return;
            }
        };
        let mut retry_window_ms = 1000_u64;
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
            if let Some(guard) = &pilot_guard {
                let check = tokio::select! {
                    biased;
                    _ = stop.cancelled() => break,
                    changed = leases.changed() => {
                        if changed.is_err() { break; }
                        continue;
                    },
                    _ = tokio::time::sleep_until(deadline) => continue,
                    res = negotiate_and_pin_capabilities(
                        &base_origin,
                        &trust,
                        &guard.policy,
                        &guard.pinned,
                    ) => res,
                };
                match check {
                    Ok(mode) if native_wss_allowed(&mode) => {}
                    Ok(mode) => {
                        tracing::info!(
                            ?mode,
                            "Stopping product relay WSS for negotiated non-Native mode"
                        );
                        break;
                    }
                    Err(error)
                        if matches!(
                            error.error_code(),
                            ErrorCode::Timeout | ErrorCode::ServiceUnavailable
                        ) =>
                    {
                        // Re-negotiate after an outage. Never open a WSS on failed discovery.
                        talos_logging::report_error(&error);
                        let delay = next_retry_delay(&mut retry_window_ms);
                        tokio::select! {
                            _ = stop.cancelled() => break,
                            changed = leases.changed() => if changed.is_err() { break; },
                            _ = tokio::time::sleep(delay) => {},
                        }
                        continue;
                    }
                    Err(error) => {
                        talos_logging::report_error(&error);
                        if let Some(tx) = &failure_tx {
                            tx.send_replace(Some(error.to_api_error()));
                        }
                        break;
                    }
                }
            }
            let (connection, receivers) = Connection::new(
                lease.owner_user_id.clone(),
                lease.auth.node_id.clone(),
                router.clone(),
                media.clone(),
            );
            let _lifetime = connection.cancel_on_drop();
            let host_id = lease.auth.node_id.clone();
            let started = tokio::time::Instant::now();
            let session = connected(
                &http,
                &endpoint,
                lease.auth.clone(),
                &host_id,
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
            // De-synchronize reconnects after a shared outage. A long-lived
            // connection should not inherit the backoff of an earlier outage.
            if started.elapsed() >= Duration::from_secs(30) {
                retry_window_ms = 1000;
            }
            let delay = next_retry_delay(&mut retry_window_ms);
            tokio::select! {
                _ = stop.cancelled() => break,
                changed = leases.changed() => if changed.is_err() { break },
                _ = tokio::time::sleep(delay) => {},
            }
        }
    })
}

fn next_retry_delay(window_ms: &mut u64) -> Duration {
    let jitter = uuid::Uuid::new_v4().as_u128() as u64 % *window_ms;
    *window_ms = (*window_ms * 2).min(9800);
    Duration::from_millis(200 + jitter)
}

fn lease_deadline(lease_expires_at: i64) -> Option<tokio::time::Instant> {
    let remaining = lease_expires_at.checked_sub(chrono::Utc::now().timestamp())?;
    if remaining <= 0 {
        return None;
    }
    Some(tokio::time::Instant::now() + Duration::from_secs(remaining as u64))
}

// Root certificate loading can block. Limit both parallel builds and queued
// blocking tasks so existing sockets and lease renewals continue making progress.
async fn build_client(trust: RelayTlsTrust) -> TalosResult<reqwest::Client> {
    static BUILDS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    let permit = BUILDS
        .acquire()
        .await
        .expect("TLS semaphore is never closed");
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        client(&trust)
    })
    .await
    .map_err(|error| TalosError::internal_with_source("Build relay client.", error))?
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

async fn connected(
    http: &reqwest::Client,
    endpoint: &str,
    auth: ConnectionAuth,
    host_id: &str,
    connection: Arc<Connection>,
    mut receivers: Receivers,
) -> Result<(), ConnectError> {
    let (mut socket, compact) = tokio::time::timeout(Duration::from_secs(10), async {
        let response = http
            .get(endpoint)
            .header(RELAY_CODEC_HEADER, RELAY_COMPACT_CODEC)
            .upgrade()
            .web_socket_config(
                tungstenite::protocol::WebSocketConfig::default()
                    .max_message_size(Some(RELAY_MAX_FRAME_BYTES))
                    .max_frame_size(Some(RELAY_MAX_FRAME_BYTES)),
            )
            .send()
            .await?;
        let compact = response
            .headers()
            .get(RELAY_CODEC_HEADER)
            .is_some_and(|v| v == RELAY_COMPACT_CODEC);
        response.into_websocket().await.map(|ws| (ws, compact))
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
    let hello_payload =
        serde_json::to_string(&HostToRelay::hello(host_id, auth)).map_err(|error| {
            ConnectError::Fatal(TalosError::internal_with_source(
                "Encode product relay authentication.",
                error,
            ))
        })?;
    socket
        .send(if compact {
            Message::Binary(hello_payload.into_bytes().into())
        } else {
            Message::Text(hello_payload)
        })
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
        .ok_or_else(|| ConnectError::Retryable(unavailable()))?
        .map_err(|error| ConnectError::Retryable(socket_error(error)))?;
    if matches!(first, Message::Close { .. }) {
        return Err(ConnectError::Retryable(unavailable()));
    }
    match decode(first, false).map_err(ConnectError::Fatal)? {
        Some(RelayToHost::Ready { version }) if version == RELAY_VERSION => {}
        Some(RelayToHost::Ready { .. }) => {
            return Err(ConnectError::Fatal(invalid(
                "Unsupported product relay version.",
            )));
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
                    nonce=nonce.checked_add(1).ok_or_else(unavailable)?;
                    tokio::time::timeout(Duration::from_secs(30),sink.send(Message::Ping(nonce.to_be_bytes().to_vec().into()))).await.map_err(|error|TalosError::from_source(ErrorCode::Timeout,"Product relay write timed out.",error))?.map_err(socket_error)?;
                    pending_probe=Some((nonce,tokio::time::Instant::now()+Duration::from_secs(30)));continue;
                },
                frame=receivers.recv()=>frame.ok_or_else(unavailable)?,
            };
            // Flush immediately when no other frame is ready. A bounded
            // drain prevents bulk traffic from delaying liveness checks.
            tokio::time::timeout(Duration::from_secs(30), async {
                let mut current = frame;
                let mut remaining = 64usize * 1024;
                for index in 0..8 {
                    let probe = connection.delivery_probe(&current);
                    let (message, size) = if let Some(bytes) =
                        compact.then(|| current.compact_bytes()).flatten()
                    {
                        let size = bytes.len();
                        (Message::Binary(bytes.into()), size)
                    } else {
                        let bytes = serde_json::to_string(&current).map_err(|error| {
                            TalosError::internal_with_source("Encode product relay frame.", error)
                        })?;
                        if bytes.len() > RELAY_MAX_FRAME_BYTES {
                            return Err(invalid("Product relay frame exceeds its limit."));
                        }

                        let size = bytes.len();
                        (Message::Text(bytes), size)
                    };
                    remaining = remaining.saturating_sub(size);
                    sink.feed(message).await.map_err(socket_error)?;
                    if let Some(probe) = probe {
                        sink.feed(Message::Ping(probe.to_vec().into()))
                            .await
                            .map_err(socket_error)?;
                    }
                    if index == 7 || remaining == 0 {
                        break;
                    }
                    let Some(next) = receivers.try_recv() else {
                        break;
                    };
                    current = next;
                }
                sink.flush().await.map_err(socket_error)
            })
            .await
            .map_err(|error| {
                TalosError::from_source(ErrorCode::Timeout, "Product relay write timed out.", error)
            })??;
        }
    };
    let reader = async {
        while let Some(frame) = source.next().await {
            let frame = frame.map_err(socket_error)?;
            if let Message::Pong(bytes) = &frame {
                if let Ok(bytes) = <[u8; 8]>::try_from(bytes.as_ref()) {
                    received_pong.store(u64::from_be_bytes(bytes), Ordering::Release);
                    pong_ready.notify_one();
                } else {
                    connection.delivered(bytes.as_ref());
                }
            }
            if matches!(frame, Message::Close { .. }) {
                return Ok(());
            }
            if let Some(frame) = decode(frame, compact)? {
                connection.dispatch(frame).await?;
            }
        }
        Ok(())
    };
    tokio::select! {
        _ = connection.cancelled() => Ok(()),
        r = writer => r.map_err(ConnectError::Retryable),
        r = reader => r.map_err(ConnectError::Retryable),
    }
}
fn decode(message: Message, compact: bool) -> TalosResult<Option<RelayToHost>> {
    let bytes = match message {
        Message::Text(value) => value.into_bytes(),
        Message::Binary(value) if compact => return RelayToHost::from_compact(&value).map(Some),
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
    Ok(Some(frame))
}
fn socket_error(error: reqwest_websocket::Error) -> TalosError {
    TalosError::from_source(
        ErrorCode::ServiceUnavailable,
        "Product relay transport is unavailable.",
        error,
    )
}
fn unavailable() -> TalosError {
    TalosError::new(
        ErrorCode::ServiceUnavailable,
        "Personal computer product connection is unavailable.",
    )
}

fn invalid(message: &'static str) -> TalosError {
    TalosError::new(ErrorCode::InvalidRequest, message)
}

#[cfg(test)]
mod tests;

fn product_endpoint(endpoint: &str) -> TalosResult<String> {
    let origin = validated_origin(endpoint)?;
    Ok(format!("{origin}/talos/product/connect"))
}
