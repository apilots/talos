//! Talos Relay Server provides shared HTTP and Media transport across features.
//! It owns live connections and bounded delivery with transient state only.
mod authority;
mod forward;
mod media;
mod socket;
mod state;

pub use authority::{RelayAuthority, RelayLeasePrincipal};
pub use media::RelayMediaStream;

use axum::{extract::ws::WebSocketUpgrade, routing::get, Router};
use std::{
    collections::HashMap,
    sync::{atomic::AtomicU64, Arc},
};
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub struct RelayServer {
    inner: Arc<Inner>,
}
struct Inner {
    authority: Arc<dyn RelayAuthority>,
    connections: RwLock<HashMap<String, Arc<state::Connection>>>,
    next_stream: AtomicU64,
}
impl RelayServer {
    pub fn new(authority: Arc<dyn RelayAuthority>) -> Self {
        Self {
            inner: Arc::new(Inner {
                authority,
                connections: Default::default(),
                next_stream: AtomicU64::new(1),
            }),
        }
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
            get(move |upgrade: WebSocketUpgrade| {
                let server = server.clone();
                let shutdown = shutdown.clone();
                async move {
                    upgrade
                        .max_message_size(talos_app_protocol::relay::RELAY_MAX_FRAME_BYTES)
                        .max_frame_size(talos_app_protocol::relay::RELAY_MAX_FRAME_BYTES)
                        .on_upgrade(move |socket| async move {
                            if let Err(error) = server.connected(socket, shutdown).await {
                                talos_logging::report_error(&error);
                            }
                        })
                }
            }),
        )
    }
}

#[cfg(test)]
#[path = "relay_tests.rs"]
mod tests;
