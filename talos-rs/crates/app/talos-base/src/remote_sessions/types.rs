//! Public types, configuration, traits and errors for Host remote sessions.

use std::fmt;
use std::time::Duration;

use async_trait::async_trait;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::computer_routes::{
    AuthorityBinding, AuthorizationSyncRequest, AuthorizationSyncResponse, RedeemRouteGrantRequest,
    RedeemRouteGrantResponse, RouteContractError, RouteFailureKind, RouteKind, RouteOperation,
    DEFAULT_ROUTE_FRESHNESS_SECS, MAX_ROUTE_SESSION_TTL_SECS, MAX_SYNC_COVERED_DECISIONS,
};
use talos_types::ConnectionAuth;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::connections_session::ConnectionLeaseUpdate;

/// Default periodic batched sync interval for active Hosts (5 s).
pub const DEFAULT_SYNC_BATCH_INTERVAL: Duration = Duration::from_secs(5);
/// Default per-request outbound sync timeout (3 s).
pub const DEFAULT_SYNC_TIMEOUT: Duration = Duration::from_secs(3);
/// Default freshness window from sync send time (15 s).
pub const DEFAULT_FRESHNESS_WINDOW: Duration =
    Duration::from_secs(DEFAULT_ROUTE_FRESHNESS_SECS as u64);
/// Hard cap on any alternate-route session lifetime (5 minutes).
pub const MAX_SESSION_LIFETIME: Duration = Duration::from_secs(MAX_ROUTE_SESSION_TTL_SECS as u64);
/// Default conservative clock-skew safety margin.
pub const DEFAULT_CLOCK_UNCERTAINTY: Duration = Duration::from_secs(2);
/// Default retry backoff after a transient sync failure.
pub const DEFAULT_SYNC_RETRY_BACKOFF: Duration = Duration::from_millis(250);
/// Default maximum pages accepted for a single full-snapshot reconciliation.
pub const DEFAULT_MAX_SNAPSHOT_PAGES: usize = 16;
/// Minimum non-zero periodic sync / retry / timeout floor to prevent tight spin loops.
pub const MIN_SYNC_INTERVAL_FLOOR: Duration = Duration::from_millis(50);
/// Default maximum concurrent pending admissions per Host.
pub const DEFAULT_MAX_PENDING_ADMISSIONS: usize = 64;
/// Default maximum concurrent live alternate sessions per Host (bounded by protocol sync cap).
pub const DEFAULT_MAX_LIVE_SESSIONS: usize = MAX_SYNC_COVERED_DECISIONS;

/// Tunable bounds for [`super::RemoteSessionRegistry`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteSessionConfig {
    pub sync_batch_interval: Duration,
    pub sync_timeout: Duration,
    pub freshness_window: Duration,
    pub max_session_lifetime: Duration,
    pub clock_uncertainty: Duration,
    pub sync_retry_backoff: Duration,
    pub max_snapshot_pages: usize,
    pub max_pending_admissions: usize,
    pub max_live_sessions: usize,
}

impl RemoteSessionConfig {
    /// Enforce hard protocol ceilings and non-zero lower bounds so custom
    /// configurations cannot violate v1 freshness/sync/session caps or spin-loop.
    pub fn clamped(self) -> Self {
        Self {
            sync_batch_interval: clamp_duration(
                self.sync_batch_interval,
                MIN_SYNC_INTERVAL_FLOOR,
                DEFAULT_SYNC_BATCH_INTERVAL,
                DEFAULT_SYNC_BATCH_INTERVAL,
            ),
            sync_timeout: clamp_duration(
                self.sync_timeout,
                MIN_SYNC_INTERVAL_FLOOR,
                DEFAULT_SYNC_TIMEOUT,
                DEFAULT_SYNC_TIMEOUT,
            ),
            freshness_window: clamp_duration(
                self.freshness_window,
                Duration::from_secs(1),
                DEFAULT_FRESHNESS_WINDOW,
                DEFAULT_FRESHNESS_WINDOW,
            ),
            max_session_lifetime: clamp_duration(
                self.max_session_lifetime,
                Duration::from_secs(1),
                MAX_SESSION_LIFETIME,
                MAX_SESSION_LIFETIME,
            ),
            clock_uncertainty: self.clock_uncertainty,
            sync_retry_backoff: clamp_duration(
                self.sync_retry_backoff,
                MIN_SYNC_INTERVAL_FLOOR,
                DEFAULT_SYNC_BATCH_INTERVAL,
                DEFAULT_SYNC_RETRY_BACKOFF,
            ),
            max_snapshot_pages: self.max_snapshot_pages.clamp(1, DEFAULT_MAX_SNAPSHOT_PAGES),
            max_pending_admissions: self
                .max_pending_admissions
                .clamp(1, MAX_SYNC_COVERED_DECISIONS),
            max_live_sessions: self.max_live_sessions.clamp(1, MAX_SYNC_COVERED_DECISIONS),
        }
    }
}

fn clamp_duration(
    value: Duration,
    min: Duration,
    max: Duration,
    default_if_zero: Duration,
) -> Duration {
    if value.is_zero() {
        default_if_zero
    } else {
        value.clamp(min, max)
    }
}

impl Default for RemoteSessionConfig {
    fn default() -> Self {
        Self {
            sync_batch_interval: DEFAULT_SYNC_BATCH_INTERVAL,
            sync_timeout: DEFAULT_SYNC_TIMEOUT,
            freshness_window: DEFAULT_FRESHNESS_WINDOW,
            max_session_lifetime: MAX_SESSION_LIFETIME,
            clock_uncertainty: DEFAULT_CLOCK_UNCERTAINTY,
            sync_retry_backoff: DEFAULT_SYNC_RETRY_BACKOFF,
            max_snapshot_pages: DEFAULT_MAX_SNAPSHOT_PAGES,
            max_pending_admissions: DEFAULT_MAX_PENDING_ADMISSIONS,
            max_live_sessions: DEFAULT_MAX_LIVE_SESSIONS,
        }
    }
}

/// Outbound Host -> Control transport for grant redemption and authorization sync.
///
/// The HTTP adapter over [`crate::connections_client::ConnectionsClient`] is injected
/// separately; this trait owns no HTTP, TLS or provider logic.
#[async_trait]
pub trait RemoteControlTransport: Send + Sync {
    async fn redeem(
        &self,
        lease: &ConnectionAuth,
        request: RedeemRouteGrantRequest,
    ) -> TalosResult<RedeemRouteGrantResponse>;

    async fn sync_authorization(
        &self,
        lease: &ConnectionAuth,
        request: AuthorizationSyncRequest,
    ) -> TalosResult<AuthorizationSyncResponse>;
}

/// Monotonic and wall clock source used to bound deadlines conservatively.
pub trait RemoteSessionClock: Send + Sync {
    fn now_monotonic(&self) -> Instant;
    fn now_unix_secs(&self) -> i64;
}

/// Production clock backed by `tokio::time::Instant` and `chrono::Utc`.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemRemoteSessionClock;

impl RemoteSessionClock for SystemRemoteSessionClock {
    fn now_monotonic(&self) -> Instant {
        Instant::now()
    }

    fn now_unix_secs(&self) -> i64 {
        chrono::Utc::now().timestamp()
    }
}

/// Current Host authority context synchronized from registration and `route-state`.
/// Intentionally omits `Debug` because `lease` carries a secret token.
#[derive(Clone)]
pub struct HostAuthorityContext {
    pub computer_id: String,
    pub host_incarnation: String,
    pub authority_epoch: String,
    pub deployment_revision: u64,
    pub lease: Option<ConnectionLeaseUpdate>,
}

/// Typed admission, sync and request authorization error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteSessionError {
    pub kind: RouteFailureKind,
    pub message: String,
}

impl RemoteSessionError {
    pub fn new(kind: RouteFailureKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

impl fmt::Display for RemoteSessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}: {}", self.kind, self.message)
    }
}

impl std::error::Error for RemoteSessionError {}

impl From<RouteContractError> for RemoteSessionError {
    fn from(error: RouteContractError) -> Self {
        Self::new(error.failure_kind(), error.to_string())
    }
}

impl From<RemoteSessionError> for TalosError {
    fn from(error: RemoteSessionError) -> Self {
        let code = match error.kind {
            RouteFailureKind::Unauthenticated => ErrorCode::Unauthenticated,
            RouteFailureKind::AccessDenied
            | RouteFailureKind::AccessRevoked
            | RouteFailureKind::OperationNotAllowed => ErrorCode::PermissionDenied,
            RouteFailureKind::GrantInvalidOrConsumed
            | RouteFailureKind::StaleAuthorityEpoch
            | RouteFailureKind::LeaseUnavailableOrExpired
            | RouteFailureKind::FreshnessExpired => ErrorCode::ResourceExpired,
            RouteFailureKind::ConflictingRouteMode => ErrorCode::Conflict,
            _ => ErrorCode::InvalidRequest,
        };
        TalosError::new(code, error.message)
    }
}

/// Verified scoped remote principal attached to an admitted route session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedRemotePrincipal {
    pub route_session_id: String,
    pub decision_id: String,
    pub issuer: String,
    pub account_id: String,
    pub actor_id: String,
    pub actor_profile: talos_types::RouteActorProfile,
    pub access_scope: Option<[u8; 32]>,
    pub device_key_id: String,
    pub target_session_id: String,
    pub allowed_operations: Vec<RouteOperation>,
    pub binding: AuthorityBinding,
    pub route_kind: RouteKind,
    pub route_id: String,
    pub origin: String,
    pub authorization_generation: u64,
}

/// Input to establish a scoped Direct or Tunnel session on the restricted Host.
#[derive(Clone, PartialEq, Eq)]
pub struct AdmitRemoteSessionRequest {
    pub grant_token: String,
    pub route_id: String,
    pub route_kind: RouteKind,
    pub origin: String,
    pub binding_revision: u64,
    pub device_key_id: String,
    pub target_session_id: String,
    pub requested_operations: Vec<RouteOperation>,
}

impl fmt::Debug for AdmitRemoteSessionRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AdmitRemoteSessionRequest")
            .field("grant_token", &"[REDACTED]")
            .field("route_id", &self.route_id)
            .field("route_kind", &self.route_kind)
            .field("origin", &self.origin)
            .field("binding_revision", &self.binding_revision)
            .field("device_key_id", &self.device_key_id)
            .field("target_session_id", &self.target_session_id)
            .field("requested_operations", &self.requested_operations)
            .finish()
    }
}

/// Published route session returned after redemption and covering authorization sync.
#[derive(Clone)]
pub struct AdmittedRemoteSession {
    pub route_session_id: String,
    pub session_token: String,
    pub decision_id: String,
    pub route_id: String,
    pub route_kind: RouteKind,
    pub allowed_operations: Vec<RouteOperation>,
    pub expires_at: i64,
    pub principal: VerifiedRemotePrincipal,
    pub cancel: CancellationToken,
}

impl fmt::Debug for AdmittedRemoteSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AdmittedRemoteSession")
            .field("route_session_id", &self.route_session_id)
            .field("session_token", &"[REDACTED]")
            .field("decision_id", &self.decision_id)
            .field("route_id", &self.route_id)
            .field("route_kind", &self.route_kind)
            .field("allowed_operations", &self.allowed_operations)
            .field("expires_at", &self.expires_at)
            .field("principal", &self.principal)
            .finish()
    }
}

/// Request metadata checked by the restricted Gateway router on every product call.
#[derive(Clone, Copy)]
pub struct AuthorizeOperationRequest<'a> {
    pub route_session_id: &'a str,
    pub session_token: &'a str,
    pub route_id: &'a str,
    pub route_kind: RouteKind,
    pub origin: &'a str,
    pub device_key_id: &'a str,
    pub target_session_id: &'a str,
    pub operation: RouteOperation,
}
