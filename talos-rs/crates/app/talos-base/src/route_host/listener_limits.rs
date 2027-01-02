//! Bounded per-source concurrency, anonymous setup rate limiting, and 5-second
//! setup POST body/duration enforcement for [`super::listener::RestrictedHttpsListener`].

use std::collections::HashMap;
use std::convert::Infallible;
#[cfg(any(unix, test))]
use std::fmt;
use std::future::Future;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use axum::body::Body;
use axum::http::header::{CONNECTION, HOST};
use axum::http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode};
use axum::Router;
#[cfg(any(unix, test))]
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
#[cfg(any(unix, test))]
use base64::Engine as _;
use hyper::body::Incoming;
use hyper::service::Service as HyperService;
use hyper_util::service::TowerToHyperService;
#[cfg(any(unix, test))]
use ring::rand::{SecureRandom, SystemRandom};
use talos_types::computer_routes::{PATH_ROUTE_SESSIONS, PATH_ROUTE_SESSION_CHALLENGE};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::proof::sha256_bytes;

/// Default per-source concurrent connection cap on a restricted HTTPS listener.
pub const DEFAULT_RESTRICTED_LISTENER_MAX_CONNS_PER_SOURCE: usize = 8;
/// Default maximum anonymous setup requests allowed per source IP per window.
pub const DEFAULT_RESTRICTED_LISTENER_SETUP_RATE_LIMIT: u32 = 30;
/// Default rate-limit window duration for anonymous setup endpoints.
pub const DEFAULT_RESTRICTED_LISTENER_SETUP_RATE_WINDOW: Duration = Duration::from_secs(60);
/// Default maximum tracked source IPs in concurrency and rate-limit tables.
pub const DEFAULT_RESTRICTED_LISTENER_MAX_TRACKED_SOURCES: usize = 1024;
/// Default total timeout (including POST body read) for anonymous setup requests (5 s).
pub const DEFAULT_RESTRICTED_LISTENER_SETUP_TIMEOUT: Duration = Duration::from_secs(5);
/// Default maximum POST body bytes buffered for anonymous setup requests (16 KiB).
pub const DEFAULT_RESTRICTED_LISTENER_MAX_SETUP_BODY_BYTES: usize = 16 * 1024;

/// Private internal header used only while an in-process Host Tunnel readiness
/// probe is actively in flight. Always stripped before forwarding to the router.
const INTERNAL_EDGE_PROBE_HEADER: &str = "x-talos-edge-probe";
#[cfg(any(unix, test))]
const MAX_ACTIVE_LOCAL_EDGE_PROBES: usize = 32;
#[cfg(any(unix, test))]
const MAX_LOCAL_EDGE_PROBE_TTL: Duration = Duration::from_secs(10);
#[cfg(any(unix, test))]
const LOCAL_EDGE_PROBE_TOKEN_BYTES: usize = 32;
const MAX_LOCAL_EDGE_PROBE_HEADER_BYTES: usize = 128;

struct LocalEdgeProbeEntry {
    expected_host_lower: String,
    expires_at: Instant,
}

struct LocalEdgeProbeRegistry {
    entries: Mutex<HashMap<[u8; 32], LocalEdgeProbeEntry>>,
}

impl LocalEdgeProbeRegistry {
    fn new() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
        }
    }

    #[cfg(any(unix, test))]
    fn register(
        self: &Arc<Self>,
        expected_host: &str,
        ttl: Duration,
        now: Instant,
    ) -> Option<LocalEdgeProbeGuard> {
        if expected_host.is_empty()
            || !expected_host.is_ascii()
            || expected_host
                .bytes()
                .any(|b| b.is_ascii_whitespace() || matches!(b, b':' | b'/' | b'?' | b'#'))
            || ttl.is_zero()
        {
            return None;
        }
        let mut raw = [0u8; LOCAL_EDGE_PROBE_TOKEN_BYTES];
        SystemRandom::new().fill(&mut raw).ok()?;
        let token = URL_SAFE_NO_PAD.encode(raw);
        let digest = sha256_bytes(token.as_bytes());
        let expires_at = now + ttl.min(MAX_LOCAL_EDGE_PROBE_TTL);

        let mut guard = self.entries.lock().expect("local edge probe lock");
        guard.retain(|_, entry| entry.expires_at > now);
        if guard.len() >= MAX_ACTIVE_LOCAL_EDGE_PROBES {
            return None;
        }
        guard.insert(
            digest,
            LocalEdgeProbeEntry {
                expected_host_lower: expected_host.to_ascii_lowercase(),
                expires_at,
            },
        );
        Some(LocalEdgeProbeGuard {
            registry: Arc::clone(self),
            digest,
            token,
        })
    }

    #[cfg(any(unix, test))]
    fn remove(&self, digest: &[u8; 32]) {
        if let Ok(mut guard) = self.entries.lock() {
            guard.remove(digest);
        }
    }

    /// Always strips `INTERNAL_EDGE_PROBE_HEADER` from `req` and consumes any
    /// matching live registration. Returns `true` only when a live, unexpired
    /// local probe registration was consumed on a loopback `POST` to the exact
    /// challenge route with a matching single `Host` header.
    fn consume_and_strip<B>(&self, req: &mut Request<B>, peer_ip: IpAddr, now: Instant) -> bool {
        let Some(token) = take_single_probe_header(req.headers_mut()) else {
            return false;
        };
        let digest = sha256_bytes(token.as_bytes());
        let entry = {
            let mut guard = self.entries.lock().expect("local edge probe lock");
            guard.retain(|_, entry| entry.expires_at > now);
            guard.remove(&digest)
        };
        let Some(entry) = entry else {
            return false;
        };
        peer_ip.is_loopback()
            && *req.method() == Method::POST
            && req.uri().path() == PATH_ROUTE_SESSION_CHALLENGE
            && req.uri().query().is_none()
            && request_matches_expected_host(req, &entry.expected_host_lower)
    }
}

/// Scoped RAII registration for one live in-flight Host Tunnel readiness probe.
/// Dropping the guard immediately revokes the marker if it was not yet consumed.
#[cfg(any(unix, test))]
pub(super) struct LocalEdgeProbeGuard {
    registry: Arc<LocalEdgeProbeRegistry>,
    digest: [u8; 32],
    token: String,
}

#[cfg(any(unix, test))]
impl fmt::Debug for LocalEdgeProbeGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalEdgeProbeGuard")
            .field("token", &"[REDACTED]")
            .finish()
    }
}

#[cfg(any(unix, test))]
impl LocalEdgeProbeGuard {
    pub(super) fn header_name(&self) -> &'static str {
        INTERNAL_EDGE_PROBE_HEADER
    }

    pub(super) fn header_value(&self) -> &str {
        &self.token
    }
}

#[cfg(any(unix, test))]
impl Drop for LocalEdgeProbeGuard {
    fn drop(&mut self) {
        self.registry.remove(&self.digest);
    }
}

static LOCAL_EDGE_PROBES: OnceLock<Arc<LocalEdgeProbeRegistry>> = OnceLock::new();

fn local_edge_probes() -> &'static Arc<LocalEdgeProbeRegistry> {
    LOCAL_EDGE_PROBES.get_or_init(|| Arc::new(LocalEdgeProbeRegistry::new()))
}

/// Register a one-use, short-lived, unguessable in-memory marker for an
/// actively in-flight local Tunnel readiness probe targeting `expected_host`.
#[cfg(any(unix, test))]
pub(super) fn register_local_edge_probe(
    expected_host: &str,
    ttl: Duration,
) -> Option<LocalEdgeProbeGuard> {
    local_edge_probes().register(expected_host, ttl, Instant::now())
}

fn consume_and_strip_local_edge_probe<B>(
    req: &mut Request<B>,
    peer_ip: IpAddr,
    now: Instant,
) -> bool {
    local_edge_probes().consume_and_strip(req, peer_ip, now)
}

fn take_single_probe_header(headers: &mut HeaderMap) -> Option<String> {
    let mut values = headers.get_all(INTERNAL_EDGE_PROBE_HEADER).iter();
    let first = values.next();
    let duplicate = values.next().is_some();
    let extracted = match (first, duplicate) {
        (Some(value), false) => value
            .to_str()
            .ok()
            .filter(|s| !s.is_empty() && s.len() <= MAX_LOCAL_EDGE_PROBE_HEADER_BYTES)
            .map(str::to_owned),
        _ => None,
    };
    headers.remove(INTERNAL_EDGE_PROBE_HEADER);
    extracted
}

fn host_authority_matches(candidate: &str, expected_host_lower: &str) -> bool {
    let candidate = candidate.strip_suffix(":443").unwrap_or(candidate);
    !candidate.is_empty() && candidate.eq_ignore_ascii_case(expected_host_lower)
}

fn request_matches_expected_host<B>(req: &Request<B>, expected_host_lower: &str) -> bool {
    if let Some(authority) = req.uri().authority() {
        if !host_authority_matches(authority.as_str(), expected_host_lower) {
            return false;
        }
    }
    let mut values = req.headers().get_all(HOST).iter();
    let Some(first) = values.next() else {
        return false;
    };
    if values.next().is_some() {
        return false;
    }
    first
        .to_str()
        .ok()
        .is_some_and(|host| host_authority_matches(host, expected_host_lower))
}

/// Bounded per-source connection concurrency tracker.
pub(super) struct SourceConcurrencyLimiter {
    max_per_source: usize,
    max_tracked_sources: usize,
    active: Mutex<HashMap<IpAddr, usize>>,
}

impl SourceConcurrencyLimiter {
    pub(super) fn new(max_per_source: usize, max_tracked_sources: usize) -> Self {
        Self {
            max_per_source,
            max_tracked_sources,
            active: Mutex::new(HashMap::new()),
        }
    }

    pub(super) fn try_acquire(self: &Arc<Self>, peer_ip: IpAddr) -> Option<SourceConnectionPermit> {
        let mut guard = self.active.lock().expect("source concurrency lock");
        let count = guard.get(&peer_ip).copied().unwrap_or(0);
        if count >= self.max_per_source {
            return None;
        }
        if count == 0 && guard.len() >= self.max_tracked_sources {
            return None;
        }
        guard.insert(peer_ip, count + 1);
        Some(SourceConnectionPermit {
            limiter: Arc::clone(self),
            peer_ip,
        })
    }
}

pub(super) struct SourceConnectionPermit {
    limiter: Arc<SourceConcurrencyLimiter>,
    peer_ip: IpAddr,
}

impl Drop for SourceConnectionPermit {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.limiter.active.lock() {
            if let Some(count) = guard.get_mut(&self.peer_ip) {
                if *count <= 1 {
                    guard.remove(&self.peer_ip);
                } else {
                    *count -= 1;
                }
            }
        }
    }
}

struct RateWindow {
    started_at: Instant,
    count: u32,
}

/// Bounded per-source fixed-window rate limiter for anonymous setup endpoints.
pub(super) struct SetupRateLimiter {
    max_requests: u32,
    window: Duration,
    max_tracked_sources: usize,
    windows: Mutex<HashMap<IpAddr, RateWindow>>,
}

impl SetupRateLimiter {
    pub(super) fn new(max_requests: u32, window: Duration, max_tracked_sources: usize) -> Self {
        Self {
            max_requests,
            window,
            max_tracked_sources,
            windows: Mutex::new(HashMap::new()),
        }
    }

    pub(super) fn allow(&self, peer_ip: IpAddr, now: Instant) -> bool {
        let mut guard = self.windows.lock().expect("setup rate limiter lock");
        if guard.len() >= self.max_tracked_sources && !guard.contains_key(&peer_ip) {
            guard.retain(|_, w| now.saturating_duration_since(w.started_at) < self.window);
            if guard.len() >= self.max_tracked_sources {
                // Fail closed when bounded tracking table is saturated.
                return false;
            }
        }
        let entry = guard.entry(peer_ip).or_insert(RateWindow {
            started_at: now,
            count: 0,
        });
        if now.saturating_duration_since(entry.started_at) >= self.window {
            entry.started_at = now;
            entry.count = 0;
        }
        if entry.count >= self.max_requests {
            return false;
        }
        entry.count += 1;
        true
    }
}

/// Returns `true` for anonymous setup routes (`POST /v1/route-sessions/challenge`
/// and `POST /v1/route-sessions`) that must be bounded by setup rate and timeout limits.
pub(super) fn is_anonymous_setup_request(method: &Method, path: &str) -> bool {
    *method == Method::POST && (path == PATH_ROUTE_SESSION_CHALLENGE || path == PATH_ROUTE_SESSIONS)
}

#[derive(Clone)]
pub(super) struct RestrictedConnectionService {
    router: Router,
    peer_ip: IpAddr,
    rate_limiter: Arc<SetupRateLimiter>,
    setup_timeout: Duration,
    max_setup_body_bytes: usize,
    close_connection: CancellationToken,
}

impl RestrictedConnectionService {
    pub(super) fn new(
        router: Router,
        peer_ip: IpAddr,
        rate_limiter: Arc<SetupRateLimiter>,
        setup_timeout: Duration,
        max_setup_body_bytes: usize,
        close_connection: CancellationToken,
    ) -> Self {
        Self {
            router,
            peer_ip,
            rate_limiter,
            setup_timeout,
            max_setup_body_bytes,
            close_connection,
        }
    }
}

impl HyperService<Request<Incoming>> for RestrictedConnectionService {
    type Response = Response<Body>;
    type Error = Infallible;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn call(&self, mut req: Request<Incoming>) -> Self::Future {
        let router = self.router.clone();
        let peer_ip = self.peer_ip;
        let rate_limiter = Arc::clone(&self.rate_limiter);
        let setup_timeout = self.setup_timeout;
        let max_setup_body_bytes = self.max_setup_body_bytes;
        let close_connection = self.close_connection.clone();

        Box::pin(async move {
            let now = Instant::now();
            let local_edge_probe = consume_and_strip_local_edge_probe(&mut req, peer_ip, now);
            let is_setup = is_anonymous_setup_request(req.method(), req.uri().path());
            if !is_setup {
                // Admitted product reads and SSE streams are never subjected to
                // the anonymous setup timeout; their lifetime is governed by
                // RemoteSessionRegistry cancellation tokens.
                let service = TowerToHyperService::new(router);
                return service.call(req.map(Body::new)).await;
            }

            if !local_edge_probe && !rate_limiter.allow(peer_ip, now) {
                close_connection.cancel();
                return Ok(closed_status_response(
                    StatusCode::TOO_MANY_REQUESTS,
                    "Anonymous route setup rate limit exceeded.",
                ));
            }

            let timed = tokio::time::timeout(setup_timeout, async move {
                let (parts, incoming) = req.into_parts();
                let bytes =
                    match axum::body::to_bytes(Body::new(incoming), max_setup_body_bytes).await {
                        Ok(bytes) => bytes,
                        Err(_) => {
                            return Err(StatusCode::PAYLOAD_TOO_LARGE);
                        }
                    };
                let buffered_req = Request::from_parts(parts, Body::from(bytes));
                let service = TowerToHyperService::new(router);
                Ok(service.call(buffered_req).await)
            })
            .await;

            match timed {
                Ok(Ok(Ok(mut response))) => {
                    response
                        .headers_mut()
                        .insert(CONNECTION, HeaderValue::from_static("close"));
                    Ok(response)
                }
                Ok(Ok(Err(infallible))) => match infallible {},
                Ok(Err(status)) => {
                    close_connection.cancel();
                    Ok(closed_status_response(
                        status,
                        "Anonymous route setup request body exceeded limit or failed.",
                    ))
                }
                Err(_) => {
                    close_connection.cancel();
                    Ok(closed_status_response(
                        StatusCode::REQUEST_TIMEOUT,
                        "Anonymous route setup request timed out.",
                    ))
                }
            }
        })
    }
}

fn closed_status_response(status: StatusCode, message: &'static str) -> Response<Body> {
    let mut response = Response::new(Body::from(message));
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert(CONNECTION, HeaderValue::from_static("close"));
    response
}
