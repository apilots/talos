//! Real HTTPS restricted Host ingress listener implementing
//! [`crate::connector_supervisor::RestrictedListenerController`].
//!
//! Binds strictly to an explicit approved interface (loopback for local Tunnel
//! targets, or RFC 1918 / ULA private unicast for LAN Direct), uses only an
//! explicitly injected TLS certificate and private key (no ambient credentials
//! or wildcard binds), enforces bounded connection and handshake limits, and
//! publishes/withdraws lease-bound [`DirectEndpointPublication`] descriptors.

use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use hyper_util::rt::{TokioIo, TokioTimer};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::computer_routes::{
    validate_https_origin, DirectEndpointPublication, RouteKind, RouteOperation,
};
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tokio::task::{JoinHandle, JoinSet};
use tokio_rustls::TlsAcceptor;
use tokio_util::sync::CancellationToken;

use crate::connector_supervisor::{RestrictedListenerController, RestrictedListenerStatus};

use super::listener_limits::{
    RestrictedConnectionService, SetupRateLimiter, SourceConcurrencyLimiter,
    DEFAULT_RESTRICTED_LISTENER_MAX_CONNS_PER_SOURCE,
    DEFAULT_RESTRICTED_LISTENER_MAX_SETUP_BODY_BYTES,
    DEFAULT_RESTRICTED_LISTENER_MAX_TRACKED_SOURCES, DEFAULT_RESTRICTED_LISTENER_SETUP_RATE_LIMIT,
    DEFAULT_RESTRICTED_LISTENER_SETUP_RATE_WINDOW, DEFAULT_RESTRICTED_LISTENER_SETUP_TIMEOUT,
};

/// Default maximum concurrent TLS connections on a restricted Host listener.
pub const DEFAULT_RESTRICTED_LISTENER_MAX_CONNECTIONS: usize = 64;
/// Default TLS handshake timeout on a restricted Host listener.
pub const DEFAULT_RESTRICTED_LISTENER_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// Default HTTP/1 header read timeout on a restricted Host listener.
pub const DEFAULT_RESTRICTED_LISTENER_HEADER_TIMEOUT: Duration = Duration::from_secs(10);
/// Default graceful shutdown drain timeout when stopping the restricted listener.
pub const DEFAULT_RESTRICTED_LISTENER_STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// Factory invoked with `(host_incarnation, bound_addr)` to construct the
/// restricted [`Router`] (e.g. via `HttpServer::restricted_remote_router`).
pub(super) type RestrictedRouterFactory =
    Arc<dyn Fn(&str, SocketAddr) -> TalosResult<Router> + Send + Sync>;

/// Explicitly injected TLS certificate chain and PKCS#8 private key for a
/// restricted Host HTTPS listener. Never reads ambient keychains or files.
pub struct RestrictedTlsIdentity {
    server_config: Arc<rustls::ServerConfig>,
    cert_count: usize,
}

impl fmt::Debug for RestrictedTlsIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RestrictedTlsIdentity")
            .field("cert_count", &self.cert_count)
            .field("private_key", &"[REDACTED]")
            .finish()
    }
}

impl Clone for RestrictedTlsIdentity {
    fn clone(&self) -> Self {
        Self {
            server_config: Arc::clone(&self.server_config),
            cert_count: self.cert_count,
        }
    }
}

impl RestrictedTlsIdentity {
    /// Construct and validate a TLS server identity from DER-encoded certificates
    /// and a PKCS#8 DER-encoded private key.
    pub fn from_der(cert_chain_der: Vec<Vec<u8>>, pkcs8_key_der: Vec<u8>) -> TalosResult<Self> {
        if cert_chain_der.is_empty() || cert_chain_der.iter().any(Vec::is_empty) {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Restricted HTTPS listener requires at least one non-empty certificate.",
            ));
        }
        if pkcs8_key_der.is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Restricted HTTPS listener requires a non-empty PKCS#8 private key.",
            ));
        }
        let cert_count = cert_chain_der.len();
        let certs: Vec<CertificateDer<'static>> = cert_chain_der
            .into_iter()
            .map(CertificateDer::from)
            .collect();
        let key: PrivateKeyDer<'static> = PrivatePkcs8KeyDer::from(pkcs8_key_der).into();
        let server_config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .and_then(|builder| builder.with_no_client_auth().with_single_cert(certs, key))
        .map_err(|error| {
            TalosError::from_source(
                ErrorCode::InvalidRequest,
                "Invalid TLS certificate or private key for restricted HTTPS listener.",
                error,
            )
        })?;
        Ok(Self {
            server_config: Arc::new(server_config),
            cert_count,
        })
    }

    fn acceptor(&self) -> TlsAcceptor {
        TlsAcceptor::from(Arc::clone(&self.server_config))
    }
}

/// Optional LAN Direct publication metadata attached to a running restricted listener.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectPublicationConfig {
    pub route_id: String,
    pub host_key_ref: String,
    pub listener_revision: u64,
    pub capabilities: Vec<RouteOperation>,
    /// Optional explicit DNS host to advertise instead of the bound private IP literal.
    pub advertised_host: Option<String>,
}

impl DirectPublicationConfig {
    fn build_publication(
        &self,
        bound_addr: SocketAddr,
        lease_expires_at: i64,
    ) -> TalosResult<DirectEndpointPublication> {
        let origin = match &self.advertised_host {
            Some(host) => format_https_origin_host(host, bound_addr.port()),
            None => format_https_origin_addr(bound_addr),
        };
        validate_https_origin(&origin, RouteKind::Direct).map_err(TalosError::from)?;
        let publication = DirectEndpointPublication {
            route_id: self.route_id.clone(),
            origin,
            host_key_ref: self.host_key_ref.clone(),
            listener_revision: self.listener_revision,
            capabilities: self.capabilities.clone(),
            expires_at: lease_expires_at,
        };
        publication.validate().map_err(TalosError::from)?;
        Ok(publication)
    }
}

/// Configuration for [`RestrictedHttpsListener`].
#[derive(Debug, Clone)]
pub struct RestrictedHttpsListenerConfig {
    /// Explicit approved listener socket address (never `0.0.0.0` or `::`).
    pub bind_addr: SocketAddr,
    /// Injected TLS server certificate and private key.
    pub tls_identity: RestrictedTlsIdentity,
    /// When `Some`, advertises a lease-bound LAN Direct endpoint and requires
    /// `bind_addr` to be an approved private unicast LAN IP (not loopback).
    pub direct_publication: Option<DirectPublicationConfig>,
    pub max_connections: usize,
    pub max_connections_per_source: usize,
    pub setup_rate_limit_max: u32,
    pub setup_rate_limit_window: Duration,
    pub max_tracked_sources: usize,
    pub setup_request_timeout: Duration,
    pub max_setup_body_bytes: usize,
    pub handshake_timeout: Duration,
    pub header_read_timeout: Duration,
    pub stop_timeout: Duration,
}

impl RestrictedHttpsListenerConfig {
    pub fn new(bind_addr: SocketAddr, tls_identity: RestrictedTlsIdentity) -> TalosResult<Self> {
        let config = Self {
            bind_addr,
            tls_identity,
            direct_publication: None,
            max_connections: DEFAULT_RESTRICTED_LISTENER_MAX_CONNECTIONS,
            max_connections_per_source: DEFAULT_RESTRICTED_LISTENER_MAX_CONNS_PER_SOURCE,
            setup_rate_limit_max: DEFAULT_RESTRICTED_LISTENER_SETUP_RATE_LIMIT,
            setup_rate_limit_window: DEFAULT_RESTRICTED_LISTENER_SETUP_RATE_WINDOW,
            max_tracked_sources: DEFAULT_RESTRICTED_LISTENER_MAX_TRACKED_SOURCES,
            setup_request_timeout: DEFAULT_RESTRICTED_LISTENER_SETUP_TIMEOUT,
            max_setup_body_bytes: DEFAULT_RESTRICTED_LISTENER_MAX_SETUP_BODY_BYTES,
            handshake_timeout: DEFAULT_RESTRICTED_LISTENER_HANDSHAKE_TIMEOUT,
            header_read_timeout: DEFAULT_RESTRICTED_LISTENER_HEADER_TIMEOUT,
            stop_timeout: DEFAULT_RESTRICTED_LISTENER_STOP_TIMEOUT,
        };
        config.validate()?;
        Ok(config)
    }

    /// The connector multiplexes clients through a single, explicitly bound
    /// loopback source. The listener's aggregate connection cap still applies.
    pub fn new_local_connector(
        bind_addr: SocketAddr,
        identity: RestrictedTlsIdentity,
    ) -> TalosResult<Self> {
        if !bind_addr.ip().is_loopback() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Tunnel restricted listener must bind explicitly to a loopback interface.",
            ));
        }
        let mut config = Self::new(bind_addr, identity)?;
        config.max_connections_per_source = config.max_connections;
        config.setup_rate_limit_max = 120;
        Ok(config)
    }

    pub fn with_direct_publication(
        mut self,
        publication: DirectPublicationConfig,
    ) -> TalosResult<Self> {
        self.direct_publication = Some(publication);
        self.validate()?;
        Ok(self)
    }

    pub fn validate(&self) -> TalosResult<()> {
        validate_approved_listener_addr(self.bind_addr, self.direct_publication.is_some())?;
        if self.max_connections == 0
            || self.max_connections_per_source == 0
            || self.setup_rate_limit_max == 0
            || self.setup_rate_limit_window.is_zero()
            || self.max_tracked_sources == 0
            || self.setup_request_timeout.is_zero()
            || self.max_setup_body_bytes == 0
            || self.handshake_timeout.is_zero()
            || self.header_read_timeout.is_zero()
            || self.stop_timeout.is_zero()
        {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Restricted HTTPS listener connection and timeout limits must be positive.",
            ));
        }
        if let Some(direct) = &self.direct_publication {
            if direct.route_id.trim().is_empty()
                || direct.host_key_ref.trim().is_empty()
                || direct.listener_revision == 0
                || direct.capabilities.is_empty()
            {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Direct publication requires routeId, hostKeyRef, positive revision and capabilities.",
                ));
            }
            // Validate advertised host eagerly with a representative port if port is 0.
            let sample_port = if self.bind_addr.port() == 0 {
                443
            } else {
                self.bind_addr.port()
            };
            let sample_addr = SocketAddr::new(self.bind_addr.ip(), sample_port);
            let _ = direct.build_publication(sample_addr, 1)?;
        }
        Ok(())
    }
}

/// Validate that `addr` is an explicit approved listener interface.
///
/// Rejects wildcard (`0.0.0.0`, `::`), link-local, multicast, broadcast and
/// public internet addresses. Allows loopback only when Direct LAN publication
/// is disabled (local Tunnel connector target).
pub fn validate_approved_listener_addr(addr: SocketAddr, direct_enabled: bool) -> TalosResult<()> {
    let ip = addr.ip();
    if ip.is_unspecified() {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Restricted HTTPS listener refuses wildcard bind addresses.",
        ));
    }
    if ip.is_loopback() {
        if direct_enabled {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "LAN Direct restricted listener requires an approved private LAN interface, not loopback.",
            ));
        }
        return Ok(());
    }
    if !is_approved_private_unicast(ip) {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Restricted HTTPS listener requires an explicit loopback or private unicast interface.",
        ));
    }
    Ok(())
}

struct RunningListener {
    host_incarnation: String,
    bound_addr: SocketAddr,
    status: RestrictedListenerStatus,
    stop: CancellationToken,
    task: JoinHandle<()>,
}

/// Production restricted HTTPS listener backed by `tokio-rustls` + `hyper`.
pub struct RestrictedHttpsListener {
    config: RestrictedHttpsListenerConfig,
    router_factory: RestrictedRouterFactory,
    running: Mutex<Option<RunningListener>>,
}

impl RestrictedHttpsListener {
    /// Construct a restricted HTTPS listener with an internal router factory.
    pub(super) fn new(
        config: RestrictedHttpsListenerConfig,
        router_factory: RestrictedRouterFactory,
    ) -> TalosResult<Self> {
        config.validate()?;
        Ok(Self {
            config,
            router_factory,
            running: Mutex::new(None),
        })
    }

    /// Return the currently bound socket address when running.
    pub async fn bound_addr(&self) -> Option<SocketAddr> {
        self.running
            .lock()
            .await
            .as_ref()
            .map(|running| running.bound_addr)
    }

    async fn stop_locked(&self, running: &mut Option<RunningListener>) {
        let Some(mut active) = running.take() else {
            return;
        };
        active.stop.cancel();
        if tokio::time::timeout(self.config.stop_timeout, &mut active.task)
            .await
            .is_err()
        {
            active.task.abort();
            let _ = active.task.await;
        }
    }
}

#[async_trait]
impl RestrictedListenerController for RestrictedHttpsListener {
    async fn ensure_running(
        &self,
        host_incarnation: &str,
        lease_expires_at: i64,
    ) -> TalosResult<RestrictedListenerStatus> {
        if host_incarnation.trim().is_empty() || lease_expires_at <= 0 {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Restricted HTTPS listener requires non-empty hostIncarnation and positive lease expiry.",
            ));
        }

        let mut guard = self.running.lock().await;
        if let Some(active) = guard.as_mut() {
            if active.host_incarnation == host_incarnation && !active.task.is_finished() {
                if let Some(direct) = &self.config.direct_publication {
                    active.status.direct_endpoint =
                        Some(direct.build_publication(active.bound_addr, lease_expires_at)?);
                }
                return Ok(active.status.clone());
            }
            self.stop_locked(&mut guard).await;
        }

        let listener = TcpListener::bind(self.config.bind_addr)
            .await
            .map_err(|error| {
                TalosError::from_source(
                    ErrorCode::ServiceUnavailable,
                    "Failed to bind restricted HTTPS listener on approved interface.",
                    error,
                )
            })?;
        let bound_addr = listener.local_addr().map_err(|error| {
            TalosError::internal_with_source("Read restricted HTTPS listener bound address.", error)
        })?;
        let router = (self.router_factory)(host_incarnation, bound_addr)?;
        let direct_endpoint = self
            .config
            .direct_publication
            .as_ref()
            .map(|direct| direct.build_publication(bound_addr, lease_expires_at))
            .transpose()?;
        let status = RestrictedListenerStatus {
            local_target: format_https_origin_addr(bound_addr),
            direct_endpoint,
        };

        let stop = CancellationToken::new();
        let task = spawn_https_accept_loop(
            listener,
            self.config.tls_identity.acceptor(),
            router,
            self.config.clone(),
            stop.clone(),
        );

        *guard = Some(RunningListener {
            host_incarnation: host_incarnation.to_owned(),
            bound_addr,
            status: status.clone(),
            stop,
            task,
        });
        Ok(status)
    }

    async fn status(&self) -> Option<RestrictedListenerStatus> {
        let guard = self.running.lock().await;
        guard
            .as_ref()
            .filter(|active| !active.task.is_finished())
            .map(|active| active.status.clone())
    }

    async fn stop(&self) -> TalosResult<()> {
        let mut guard = self.running.lock().await;
        self.stop_locked(&mut guard).await;
        Ok(())
    }
}

impl Drop for RestrictedHttpsListener {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.running.try_lock() {
            if let Some(active) = guard.take() {
                active.stop.cancel();
                active.task.abort();
            }
        }
    }
}

fn spawn_https_accept_loop(
    listener: TcpListener,
    acceptor: TlsAcceptor,
    router: Router,
    config: RestrictedHttpsListenerConfig,
    stop: CancellationToken,
) -> JoinHandle<()> {
    let concurrency_limiter = Arc::new(SourceConcurrencyLimiter::new(
        config.max_connections_per_source,
        config.max_tracked_sources,
    ));
    let rate_limiter = Arc::new(SetupRateLimiter::new(
        config.setup_rate_limit_max,
        config.setup_rate_limit_window,
        config.max_tracked_sources,
    ));
    tokio::spawn(async move {
        let mut connections = JoinSet::new();
        loop {
            tokio::select! {
                biased;
                _ = stop.cancelled() => break,
                Some(_) = connections.join_next() => {}
                accepted = listener.accept(), if connections.len() < config.max_connections => {
                    let (socket, peer_addr) = match accepted {
                        Ok(pair) => pair,
                        Err(error) => {
                            tracing::debug!(error = %error, "Restricted HTTPS listener accept error");
                            tokio::time::sleep(Duration::from_millis(50)).await;
                            continue;
                        }
                    };
                    let Some(permit) = concurrency_limiter.try_acquire(peer_addr.ip()) else {
                        drop(socket);
                        continue;
                    };
                    let acceptor = acceptor.clone();
                    let close_conn = CancellationToken::new();
                    let service = RestrictedConnectionService::new(
                        router.clone(),
                        peer_addr.ip(),
                        Arc::clone(&rate_limiter),
                        config.setup_request_timeout,
                        config.max_setup_body_bytes,
                        close_conn.clone(),
                    );
                    let conn_stop = stop.clone();
                    let handshake_timeout = config.handshake_timeout;
                    let header_read_timeout = config.header_read_timeout;
                    connections.spawn(async move {
                        let _permit = permit;
                        let stream = tokio::select! {
                            biased;
                            _ = conn_stop.cancelled() => return,
                            result = tokio::time::timeout(handshake_timeout, acceptor.accept(socket)) => {
                                match result {
                                    Ok(Ok(stream)) => stream,
                                    _ => return,
                                }
                            }
                        };
                        let connection = hyper::server::conn::http1::Builder::new()
                            .timer(TokioTimer::new())
                            .header_read_timeout(header_read_timeout)
                            .serve_connection(TokioIo::new(stream), service).with_upgrades();
                        tokio::pin!(connection);
                        tokio::select! {
                            biased;
                            _ = &mut connection => {}
                            _ = close_conn.cancelled() => {
                                connection.as_mut().graceful_shutdown();
                                let _ = tokio::time::timeout(
                                    Duration::from_millis(100),
                                    &mut connection,
                                )
                                .await;
                            }
                            _ = conn_stop.cancelled() => {
                                connection.as_mut().graceful_shutdown();
                                let _ = connection.await;
                            }
                        }
                    });
                }
            }
        }
        drop(listener);
        while connections.join_next().await.is_some() {}
    })
}

pub(super) fn format_https_origin_addr(addr: SocketAddr) -> String {
    match addr {
        SocketAddr::V4(v4) => format_https_origin_host(&v4.ip().to_string(), v4.port()),
        SocketAddr::V6(v6) => {
            if v6.port() == 443 {
                format!("https://[{}]", v6.ip())
            } else {
                format!("https://[{}]:{}", v6.ip(), v6.port())
            }
        }
    }
}

pub(super) fn format_https_origin_host(host: &str, port: u16) -> String {
    if port == 443 {
        format!("https://{host}")
    } else {
        format!("https://{host}:{port}")
    }
}

fn is_approved_private_unicast(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_private()
                && !v4.is_loopback()
                && !v4.is_link_local()
                && !v4.is_unspecified()
                && !v4.is_broadcast()
                && !v4.is_multicast()
        }
        IpAddr::V6(v6) => {
            let is_unique_local = (v6.segments()[0] & 0xfe00) == 0xfc00;
            let is_link_local = (v6.segments()[0] & 0xffc0) == 0xfe80;
            is_unique_local
                && !is_link_local
                && v6.to_ipv4_mapped().is_none()
                && !v6.is_loopback()
                && !v6.is_unspecified()
                && !v6.is_multicast()
        }
    }
}
