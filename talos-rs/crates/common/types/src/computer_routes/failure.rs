use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use talos_error::{ErrorCode, TalosError};
use ts_rs::TS;

use super::RouteKind;

/// High-level failure classification separating reachability/platform outcomes
/// from hard-stop trust, authorization and contract failures.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub enum RouteFailureClass {
    Reachability,
    PlatformRestriction,
    TrustFailure,
    AuthorizationFailure,
    PolicyOrContractFailure,
}

/// Typed route selection, negotiation, admission and runtime failure outcomes.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub enum RouteFailureKind {
    DirectUnsupported,
    NoLocalRoute,
    ConnectionRefused,
    ReachabilityTimeout,
    TransportLostBeforeDispatch,
    OsLocalNetworkPermissionDenied,
    PlatformVerificationUnavailable,
    TlsVerificationFailed,
    HostProofInvalid,
    OriginOrPeerMismatch,
    RedirectRejected,
    Unauthenticated,
    AccessDenied,
    AccessRevoked,
    GrantInvalidOrConsumed,
    StaleAuthorityEpoch,
    LeaseUnavailableOrExpired,
    FreshnessExpired,
    OperationNotAllowed,
    ConflictingRouteMode,
    MalformedDiscovery,
    IncompatibleProtocolVersion,
    UpgradeRequired,
    AmbiguousPlatformError,
}

impl RouteFailureKind {
    pub const fn class(self) -> RouteFailureClass {
        match self {
            Self::DirectUnsupported
            | Self::NoLocalRoute
            | Self::ConnectionRefused
            | Self::ReachabilityTimeout
            | Self::TransportLostBeforeDispatch => RouteFailureClass::Reachability,
            Self::OsLocalNetworkPermissionDenied | Self::PlatformVerificationUnavailable => {
                RouteFailureClass::PlatformRestriction
            }
            Self::TlsVerificationFailed
            | Self::HostProofInvalid
            | Self::OriginOrPeerMismatch
            | Self::RedirectRejected => RouteFailureClass::TrustFailure,
            Self::Unauthenticated
            | Self::AccessDenied
            | Self::AccessRevoked
            | Self::GrantInvalidOrConsumed
            | Self::StaleAuthorityEpoch
            | Self::LeaseUnavailableOrExpired
            | Self::FreshnessExpired => RouteFailureClass::AuthorizationFailure,
            Self::OperationNotAllowed
            | Self::ConflictingRouteMode
            | Self::MalformedDiscovery
            | Self::IncompatibleProtocolVersion
            | Self::UpgradeRequired
            | Self::AmbiguousPlatformError => RouteFailureClass::PolicyOrContractFailure,
        }
    }

    /// Only definite reachability misses and platform restrictions may fall back
    /// from LAN Direct to the single configured public forwarder.
    pub const fn permits_public_fallback(self) -> bool {
        matches!(
            self.class(),
            RouteFailureClass::Reachability | RouteFailureClass::PlatformRestriction
        )
    }

    /// Only local reachability misses may trigger temporary local LAN suppression.
    /// Authorization denials, trust failures and OS restrictions must never be
    /// suppressed as network reachability failures.
    pub const fn permits_reachability_suppression(self) -> bool {
        matches!(
            self,
            Self::NoLocalRoute | Self::ConnectionRefused | Self::ReachabilityTimeout
        )
    }
}

/// Wire-serializable typed failure detail for route negotiation and selection.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct RouteFailure {
    pub kind: RouteFailureKind,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub route_kind: Option<RouteKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "number | null", optional = nullable)]
    pub retry_after_ms: Option<u64>,
}

/// Contract validation error for v1 route payloads and deployment configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteContractError {
    ConflictingMode(&'static str),
    UntrustedOrAmbiguousConfig(&'static str),
    InvalidV1Shape(&'static str),
    IncompatibleVersion,
    LegacyClientRejected,
    StandaloneNotAllowed,
}

impl RouteContractError {
    pub const fn failure_kind(&self) -> RouteFailureKind {
        match self {
            Self::ConflictingMode(_) => RouteFailureKind::ConflictingRouteMode,
            Self::UntrustedOrAmbiguousConfig(_) => RouteFailureKind::OriginOrPeerMismatch,
            Self::InvalidV1Shape(_) => RouteFailureKind::MalformedDiscovery,
            Self::IncompatibleVersion => RouteFailureKind::IncompatibleProtocolVersion,
            Self::LegacyClientRejected | Self::StandaloneNotAllowed => {
                RouteFailureKind::UpgradeRequired
            }
        }
    }
}

impl fmt::Display for RouteContractError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ConflictingMode(msg)
            | Self::UntrustedOrAmbiguousConfig(msg)
            | Self::InvalidV1Shape(msg) => f.write_str(msg),
            Self::IncompatibleVersion => {
                f.write_str("No compatible computerRoutes protocol version was advertised.")
            }
            Self::LegacyClientRejected => {
                f.write_str("Legacy relay-only mode is disallowed by client policy.")
            }
            Self::StandaloneNotAllowed => {
                f.write_str("Standalone gateway mode is not permitted for a remote Computer.")
            }
        }
    }
}

impl std::error::Error for RouteContractError {}

impl From<RouteContractError> for TalosError {
    fn from(error: RouteContractError) -> Self {
        let code = match error {
            RouteContractError::ConflictingMode(_) => ErrorCode::Conflict,
            RouteContractError::LegacyClientRejected | RouteContractError::StandaloneNotAllowed => {
                ErrorCode::PermissionDenied
            }
            RouteContractError::UntrustedOrAmbiguousConfig(_)
            | RouteContractError::InvalidV1Shape(_)
            | RouteContractError::IncompatibleVersion => ErrorCode::InvalidRequest,
        };
        TalosError::new(code, error.to_string())
    }
}
