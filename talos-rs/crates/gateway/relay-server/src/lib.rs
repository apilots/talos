//! Talos Relay Server provides shared HTTP and Media transport across features.
//! It owns live connections and bounded delivery with transient state only.
mod admission;
mod authority;
mod forward;
mod media;
mod presence;
mod socket;
mod state;

pub use admission::RelayAttachment;

/// Optional upstream lifetime for an unfinished stream. Its owner decides
/// when to end delivery. No identity or transport policy crosses this port.
#[derive(Clone)]
pub struct RelayStreamLifetime(
    pub std::sync::Arc<dyn Fn() -> futures_util::future::BoxFuture<'static, ()> + Send + Sync>,
);

pub use authority::{RelayAuthority, RelayLeasePrincipal};
pub use media::RelayMediaStream;
pub use presence::RelayPresence;

use axum::{
    extract::ws::WebSocketUpgrade,
    http::{header, HeaderMap, StatusCode},
    response::IntoResponse,
    routing::get,
    Router,
};
use std::{
    collections::HashMap,
    sync::{atomic::AtomicU64, Arc},
    time::Duration,
};
use talos_app_protocol::relay::{RELAY_CODEC_HEADER, RELAY_COMPACT_CODEC};
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

pub const DEFAULT_FALLBACK_VALIDATION_INTERVAL: Duration = Duration::from_secs(30);

#[derive(Clone)]
pub struct RelayServer {
    inner: Arc<Inner>,
    validation_interval: Duration,
}
struct Inner {
    authority: Arc<dyn RelayAuthority>,
    presence: RelayPresence,
    connections: RwLock<HashMap<String, Arc<state::Connection>>>,
    next_stream: AtomicU64,
}
impl RelayServer {
    pub fn new(authority: Arc<dyn RelayAuthority>) -> Self {
        Self::with_presence(authority, RelayPresence::new())
    }

    pub fn with_presence(authority: Arc<dyn RelayAuthority>, presence: RelayPresence) -> Self {
        Self {
            inner: Arc::new(Inner {
                authority,
                presence,
                connections: Default::default(),
                next_stream: AtomicU64::new(1),
            }),
            validation_interval: DEFAULT_FALLBACK_VALIDATION_INTERVAL,
        }
    }

    #[must_use]
    pub fn with_validation_interval(mut self, interval: Duration) -> Self {
        self.validation_interval = interval.max(Duration::from_millis(10));
        self
    }

    pub fn validation_interval(&self) -> Duration {
        self.validation_interval
    }

    pub const fn default_validation_interval() -> Duration {
        DEFAULT_FALLBACK_VALIDATION_INTERVAL
    }

    pub fn presence(&self) -> &RelayPresence {
        &self.inner.presence
    }

    #[doc(hidden)]
    pub fn downgrade_inner(&self) -> std::sync::Weak<dyn std::any::Any + Send + Sync> {
        let inner: Arc<dyn std::any::Any + Send + Sync> = self.inner.clone();
        Arc::downgrade(&inner)
    }

    pub async fn is_connected(&self, computer_id: &str) -> bool {
        self.inner
            .connections
            .read()
            .await
            .get(computer_id)
            .is_some_and(|connection| !connection.cancel.is_cancelled())
    }
    /// Mount beside the existing product HTTP API. The host actively connects
    /// with its current node lease; no personal host listener is required.
    pub fn routes(&self, shutdown: CancellationToken) -> Router {
        let server = self.clone();
        Router::new().route(
            "/talos/product/connect",
            get(move |headers: HeaderMap, upgrade: WebSocketUpgrade| {
                let server = server.clone();
                let shutdown = shutdown.clone();
                async move {
                    // Host WSS is strictly for native Host processes; reject unexpected browser Origins.
                    if headers.contains_key(header::ORIGIN) {
                        return StatusCode::FORBIDDEN.into_response();
                    }
                    let compact = headers
                        .get(RELAY_CODEC_HEADER)
                        .is_some_and(|v| v == RELAY_COMPACT_CODEC);
                    let mut response = upgrade
                        .max_message_size(talos_app_protocol::relay::RELAY_MAX_FRAME_BYTES)
                        .max_frame_size(talos_app_protocol::relay::RELAY_MAX_FRAME_BYTES)
                        .on_upgrade(move |socket| async move {
                            if let Err(error) = server.connected(socket, shutdown, compact).await {
                                talos_logging::report_error(&error);
                            }
                        });
                    if compact && response.status() == StatusCode::SWITCHING_PROTOCOLS {
                        response.headers_mut().insert(
                            RELAY_CODEC_HEADER,
                            header::HeaderValue::from_static(RELAY_COMPACT_CODEC),
                        );
                    }
                    response
                }
            }),
        )
    }
}

#[cfg(test)]
#[path = "relay_tests.rs"]
mod tests;
