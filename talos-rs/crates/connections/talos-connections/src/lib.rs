//! Talos Connections: Computer directory, lease authority, and Relay edge routing.

mod directory;
mod http;
mod store;
mod tickets;

pub use directory::{
    ConnectionsDirectory, HEARTBEAT_INTERVAL_SECS, LEASE_SECONDS, RENEW_BEFORE_SECS,
};
pub use http::{ConnectionsConfig, ConnectionsServer};
pub use store::{
    inspect_database_read_only, run_migrations, ConnectionsStore, StoredNode, CONNECTIONS_INIT_SQL,
};
pub use tickets::{
    DesktopTicketRoute, DesktopTicketRouter, OAuthCallbackRoute, OAuthCallbackRouter,
    PreviewSubdomainRoute, TicketRouterLimits,
};

#[cfg(test)]
#[path = "connections_tests.rs"]
mod tests;
