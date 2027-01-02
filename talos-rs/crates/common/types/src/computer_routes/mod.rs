//! Additive route negotiation, control delivery, grant, redemption, sync and
//! failure classification contracts for feat-075 Computer routes (v1).
//!
//! Secret-bearing wire payloads (grants, proofs, session tokens, connector
//! credentials) use redacted `Debug` implementations so secrets cannot leak
//! into logs or traces.

use std::collections::BTreeSet;

mod binding;
pub use binding::*;
mod command_fence;
mod failure;
mod negotiation;
mod origin;
mod resolve;
mod session;
mod sync;

pub use command_fence::*;
pub use failure::*;
pub use negotiation::*;
pub use origin::{is_approved_private_unicast, validate_https_origin};
pub use resolve::*;
pub use session::*;
pub use sync::*;

/// Supported v1 protocol version for the `computerRoutes` capability extension.
pub const COMPUTER_ROUTES_PROTOCOL_V1: u32 = 1;
/// Supported v1 protocol version for LAN Direct selection.
pub const LAN_DIRECT_PROTOCOL_V1: u32 = 1;
/// Supported v1 protocol version for optional Native WSS control framing.
pub const NATIVE_CONTROL_PROTOCOL_V1: u32 = 1;

/// Maximum lifetime of a single-use alternate-route grant in seconds.
pub const MAX_ROUTE_GRANT_TTL_SECS: i64 = 30;
/// Maximum lifetime of a scoped alternate-route session in seconds (5 minutes).
pub const MAX_ROUTE_SESSION_TTL_SECS: i64 = 300;
/// Default authorization freshness window from sync send time in seconds.
pub const DEFAULT_ROUTE_FRESHNESS_SECS: i64 = 15;
/// Maximum client-side descriptor cache lifetime in seconds.
pub const MAX_ROUTE_DESCRIPTOR_CACHE_SECS: i64 = 30;
/// Maximum Tunnel activation demand reservation lifetime in seconds.
pub const MAX_DEMAND_RESERVATION_SECS: i64 = 60;

/// Maximum entries in a protocol version list.
pub const MAX_PROTOCOL_VERSIONS: usize = 16;
/// Maximum Computers requested or returned in a single bounded readiness page.
pub const MAX_READINESS_COMPUTER_IDS: usize = 256;
/// Maximum covered decision references or outcomes in a single authorization sync.
pub const MAX_SYNC_COVERED_DECISIONS: usize = 512;
/// Maximum control updates returned in a single authorization sync response.
pub const MAX_SYNC_UPDATES: usize = 512;
/// Maximum per-binding activity entries reported in a single Host state/sync call.
pub const MAX_ROUTE_BINDING_ACTIVITIES: usize = 64;

/// Host -> Control route-state publication and desired-state fetch path.
pub const PATH_HOST_ROUTE_STATE: &str = "/v1/connections/route-state";
/// Host -> Control ordered authorization invalidation and reconciliation path.
pub const PATH_HOST_AUTHORIZATION_SYNC: &str = "/v1/connections/authorization-sync";
/// Host -> Control atomic grant redemption path.
pub const PATH_HOST_GRANT_REDEEM: &str = "/v1/connections/redeem";
/// Client -> Control policy-filtered directory readiness path.
pub const PATH_CLIENT_ROUTE_READINESS: &str = "/v1/connections/route-readiness";
/// Control -> managed Host authenticated invalidation callback path.
pub const PATH_HOST_CONTROL_UPDATES: &str = "/v1/host-control/updates";
/// Client -> restricted Host stateless challenge path.
pub const PATH_ROUTE_SESSION_CHALLENGE: &str = "/v1/route-sessions/challenge";
/// Client -> restricted Host scoped route session creation path.
pub const PATH_ROUTE_SESSIONS: &str = "/v1/route-sessions";
/// Optional negotiated heartbeat response header hinting that desired route state changed.
pub const HEADER_ROUTE_STATE_HINT: &str = "x-talos-route-state-revision";

pub(crate) fn require_non_empty(
    value: &str,
    message: &'static str,
) -> Result<(), RouteContractError> {
    if value.trim().is_empty() {
        return Err(RouteContractError::InvalidV1Shape(message));
    }
    Ok(())
}

pub(crate) fn validate_operations(operations: &[RouteOperation]) -> Result<(), RouteContractError> {
    if operations.is_empty() {
        return Err(RouteContractError::InvalidV1Shape(
            "Route operation list must not be empty.",
        ));
    }
    let mut seen = BTreeSet::new();
    for &op in operations {
        if !seen.insert(op) {
            return Err(RouteContractError::InvalidV1Shape(
                "Route operation list must not contain duplicate entries.",
            ));
        }
    }
    Ok(())
}
