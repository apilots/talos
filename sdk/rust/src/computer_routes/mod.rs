//! Scoped remote Computer route management (feat-075 Stage 5 Rust SDK).
//!
//! Keeps local embedded/IPC transports untouched while providing:
//! - Fixed-origin Control discovery, negotiation pinning, readiness, resolve,
//!   bounded Tunnel demand activation, and single-use grant issuance.
//! - LAN Direct-first selection with coalescing, 150 ms cold probe budget,
//!   30 s local reachability suppression, and fail-closed trust/auth stops.
//! - Strict credential separation (Cloud bearer only on Control/Native;
//!   credential-free probes; scoped route session + device proof on Direct/Tunnel;
//!   zero local system secret forwarding).
//! - Restricted session reads and signed product dispatch for AppServerClient.

mod demand;
mod device;
pub use device::EnrolledDevice;
mod discovery;
mod handshake;
mod network;
mod pilot;
pub mod proof;
mod selection;
mod transport;

pub use discovery::{validate_cloud_access_token, validate_control_origin, DiscoveredCapabilities};
pub use network::{
    capture_os_network_snapshot, NetworkObserver, NetworkSnapshotFn, DEFAULT_NETWORK_POLL_INTERVAL,
};
pub(crate) use pilot::{ProductPayload, ProductScope, SessionRead};
pub(crate) use selection::SelectedRoute;
pub use selection::{
    ComputerConnectionManager, ComputerRouteConfig, ComputerScopeKey,
    DEFAULT_COLD_LAN_PROBE_BUDGET, DEFAULT_CONTROL_TIMEOUT, DEFAULT_LAN_SUPPRESSION_TTL,
    DEFAULT_OPERATION_TIMEOUT,
};
pub use transport::{
    validate_request_credentials, DefaultFailClosedPlatformAdapter, RemoteHttpRequest,
    RemoteHttpResponse, RemotePlatformAdapter, RemoteRouteTransport, RemoteTransportRole,
    RequestProofInput, ReqwestRouteTransport, RouteError, SessionProofInput,
    HEADER_COMPUTER_TARGET, HEADER_DEVICE_KEY_ID, HEADER_NEGOTIATED_NATIVE_FALLBACK,
    HEADER_ROUTE_DEVICE_PROOF, HEADER_ROUTE_DRAINING, HEADER_ROUTE_SESSION_TOKEN,
    SYSTEM_TOKEN_PREFIX,
};
