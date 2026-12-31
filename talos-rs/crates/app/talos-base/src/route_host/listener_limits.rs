//! Bounded per-source concurrency, anonymous setup rate limiting, and 5-second
//! setup POST body/duration enforcement for [`super::listener::RestrictedHttpsListener`].

use std::collections::HashMap;
use std::convert::Infallible;
use std::future::Future;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::http::header::CONNECTION;
use axum::http::{HeaderValue, Method, Request, Response, StatusCode};
use axum::Router;
use hyper::body::Incoming;
use hyper::service::Service as HyperService;
use hyper_util::service::TowerToHyperService;
use talos_types::computer_routes::{PATH_ROUTE_SESSIONS, PATH_ROUTE_SESSION_CHALLENGE};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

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

    fn call(&self, req: Request<Incoming>) -> Self::Future {
        let router = self.router.clone();
        let peer_ip = self.peer_ip;
        let rate_limiter = Arc::clone(&self.rate_limiter);
        let setup_timeout = self.setup_timeout;
        let max_setup_body_bytes = self.max_setup_body_bytes;
        let close_connection = self.close_connection.clone();

        Box::pin(async move {
            let is_setup = is_anonymous_setup_request(req.method(), req.uri().path());
            if !is_setup {
                // Admitted product reads and SSE streams are never subjected to
                // the anonymous setup timeout; their lifetime is governed by
                // RemoteSessionRegistry cancellation tokens.
                let service = TowerToHyperService::new(router);
                return service.call(req.map(Body::new)).await;
            }

            if !rate_limiter.allow(peer_ip, Instant::now()) {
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
