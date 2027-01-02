//! Talos Connections: Computer directory, lease authority, and Relay edge routing.

mod directory;
mod directory_cache;
mod directory_routes;
mod http;
pub mod http_routes;
pub mod provisioning;
mod store;
mod tickets;

pub use directory::{
    ConnectionsDirectory, HEARTBEAT_INTERVAL_SECS, LEASE_SECONDS, RENEW_BEFORE_SECS,
};
pub use http::{ConnectionsConfig, ConnectionsServer};
pub use http_routes::{RouteControl, HEADER_DEVICE_KEY_ID, HEADER_NEGOTIATED_NATIVE_FALLBACK};
pub use store::{
    inspect_database_read_only, inspect_route_database_read_only, run_device_migrations,
    run_migrations, run_route_migrations, ClaimCleanupResult, CleanupJobState, CleanupReason,
    ConnectionsStore, QuotaUsage, RecoverDrainingResult, ReserveBindingInput, ReserveBindingResult,
    RouteBindingState, StoredCleanupJob, StoredNode, StoredRouteBinding, CONNECTIONS_INIT_SQL,
    ROUTE_SCHEMA_VERSION,
};
pub use tickets::{
    DesktopTicketRoute, DesktopTicketRouter, OAuthCallbackRoute, OAuthCallbackRouter,
    PreviewSubdomainRoute, TicketRouterLimits,
};

#[cfg(test)]
#[path = "connections_tests.rs"]
mod tests;

pub use talos_types::PublicForwarderKind;
pub mod control;
