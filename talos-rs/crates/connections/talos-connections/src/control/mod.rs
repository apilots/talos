//! Connections Control-plane authority modules for feat-075 Computer routes.

mod demand_authorization;
pub(crate) use demand_authorization::DemandAuthorization;
pub(crate) mod device_proof;
pub(crate) mod edge_policy;
pub mod grants;
mod grants_state;

use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;

use base64::Engine;
use rand::RngCore;
use sha2::{Digest, Sha256};
use talos_auth::AccessTokenLease;
use talos_error::{ErrorCode, TalosError};
use talos_types::computer_routes::{
    AuthorityBinding, AuthorizationSyncRequest, IssueRouteGrantRequest, RedeemRouteGrantRequest,
    RedeemRouteGrantResponse, RouteContractError, RouteEndpointDescriptor, RouteFailureKind,
    RouteGrantClaims, RouteKind, RouteOperation, MAX_ROUTE_GRANT_TTL_SECS,
    MAX_ROUTE_SESSION_TTL_SECS,
};

pub use grants::GrantAuthority;

pub type AuthorityClock = Arc<dyn Fn() -> i64 + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GrantAuthorityLimits {
    pub max_pending_grants: usize,
    pub max_pending_grants_per_account: usize,
    pub max_pending_grants_per_computer: usize,
    pub max_active_decisions: usize,
    pub max_active_decisions_per_computer: usize,
    pub max_updates_per_computer: usize,
    pub max_revoked_proofs: usize,
    pub max_retired_revisions: usize,
    pub max_revoked_decisions_per_computer: usize,
    pub max_sync_decisions: usize,
    pub grant_ttl_secs: i64,
    pub session_ttl_secs: i64,
}

impl Default for GrantAuthorityLimits {
    fn default() -> Self {
        Self {
            max_pending_grants: 1024,
            max_pending_grants_per_account: 64,
            max_pending_grants_per_computer: 64,
            max_active_decisions: 4096,
            max_active_decisions_per_computer: 256,
            max_updates_per_computer: 256,
            max_revoked_proofs: 4096,
            max_retired_revisions: 4096,
            max_revoked_decisions_per_computer: 256,
            max_sync_decisions: 256,
            grant_ttl_secs: MAX_ROUTE_GRANT_TTL_SECS,
            session_ttl_secs: MAX_ROUTE_SESSION_TTL_SECS,
        }
    }
}

impl GrantAuthorityLimits {
    pub(crate) fn normalized(mut self) -> Self {
        self.max_retired_revisions = self.max_retired_revisions.max(1);
        self.grant_ttl_secs = self.grant_ttl_secs.clamp(1, MAX_ROUTE_GRANT_TTL_SECS);
        self.session_ttl_secs = self.session_ttl_secs.clamp(1, MAX_ROUTE_SESSION_TTL_SECS);
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantAuthorityError {
    pub kind: RouteFailureKind,
    pub message: String,
}

impl GrantAuthorityError {
    pub fn new(kind: RouteFailureKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

impl fmt::Display for GrantAuthorityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for GrantAuthorityError {}

impl From<RouteContractError> for GrantAuthorityError {
    fn from(error: RouteContractError) -> Self {
        Self::new(error.failure_kind(), error.to_string())
    }
}

impl From<GrantAuthorityError> for TalosError {
    fn from(error: GrantAuthorityError) -> Self {
        use RouteFailureKind as K;
        let code = match error.kind {
            K::Unauthenticated => ErrorCode::Unauthenticated,
            K::AccessDenied | K::AccessRevoked | K::OperationNotAllowed | K::UpgradeRequired => {
                ErrorCode::PermissionDenied
            }
            K::GrantInvalidOrConsumed | K::LeaseUnavailableOrExpired | K::FreshnessExpired => {
                ErrorCode::ResourceExpired
            }
            K::StaleAuthorityEpoch | K::ConflictingRouteMode => ErrorCode::Conflict,
            K::OriginOrPeerMismatch
            | K::MalformedDiscovery
            | K::IncompatibleProtocolVersion
            | K::HostProofInvalid
            | K::TlsVerificationFailed
            | K::RedirectRejected => ErrorCode::InvalidRequest,
            _ => ErrorCode::ServiceUnavailable,
        };
        TalosError::new(code, error.message)
    }
}

/// Exact live Host lease principal verified by the caller before invoking authority.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveHostLease {
    pub computer_id: String,
    pub owner_user_id: String,
    pub host_incarnation: String,
    pub lease_expires_at: i64,
}

impl LiveHostLease {
    pub(crate) fn validate_live(&self, now: i64) -> Result<(), GrantAuthorityError> {
        use RouteFailureKind::LeaseUnavailableOrExpired as Expired;
        let ok = !self.computer_id.trim().is_empty()
            && !self.owner_user_id.trim().is_empty()
            && !self.host_incarnation.trim().is_empty();
        ensure(ok, Expired, "Host lease principal is incomplete.")?;
        ensure(
            self.lease_expires_at > now,
            Expired,
            "Host lease has expired.",
        )
    }
}

/// Server-resolved active route descriptor bound to current revisions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedRouteBinding {
    pub descriptor: RouteEndpointDescriptor,
    pub binding_revision: u64,
    pub deployment_revision: u64,
}

impl ResolvedRouteBinding {
    pub(crate) fn verify_for_issue(
        &self,
        req: &IssueRouteGrantRequest,
        lease: &LiveHostLease,
        dep_rev: u64,
        now: i64,
    ) -> Result<(), GrantAuthorityError> {
        self.verify_fields(
            &req.route_id,
            req.kind,
            &req.origin,
            &req.host_incarnation,
            req.binding_revision,
            &lease.host_incarnation,
            dep_rev,
            &req.operations,
            now,
        )
    }

    pub(crate) fn verify_for_claims(
        &self,
        c: &RouteGrantClaims,
        lease: &LiveHostLease,
        dep_rev: u64,
        now: i64,
    ) -> Result<(), GrantAuthorityError> {
        self.verify_fields(
            &c.route_id,
            c.route_kind,
            &c.origin,
            &c.binding.host_incarnation,
            c.binding.binding_revision,
            &lease.host_incarnation,
            dep_rev,
            &c.allowed_operations,
            now,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn verify_fields(
        &self,
        route_id: &str,
        route_kind: RouteKind,
        origin: &str,
        inc: &str,
        bind_rev: u64,
        lease_inc: &str,
        dep_rev: u64,
        ops: &[RouteOperation],
        now: i64,
    ) -> Result<(), GrantAuthorityError> {
        use RouteFailureKind as K;
        self.descriptor.validate()?;
        ensure(
            self.deployment_revision == dep_rev,
            K::StaleAuthorityEpoch,
            "Resolved route deployment revision is stale.",
        )?;
        let d = &self.descriptor;
        ensure(
            d.expires_at > now,
            K::FreshnessExpired,
            "Resolved route descriptor has expired.",
        )?;
        let matched = d.kind == route_kind
            && d.route_id == route_id
            && d.origin.as_deref() == Some(origin)
            && d.host_incarnation == inc
            && d.host_incarnation == lease_inc
            && d.revision == bind_rev
            && self.binding_revision == bind_rev;
        ensure(
            matched,
            K::OriginOrPeerMismatch,
            "Requested route does not match resolved descriptor.",
        )?;
        let allowed: HashSet<_> = d.capabilities.iter().copied().collect();
        ensure(
            ops.iter().all(|op| allowed.contains(op)),
            K::OperationNotAllowed,
            "Requested operations exceed route capabilities.",
        )
    }
}

#[derive(Clone)]
enum ProofSource {
    AccessTokenLease(AccessTokenLease),
}

/// Revocable reference to a current authentication proof. Never holds a raw bearer.
#[derive(Clone)]
pub struct CurrentProofRef {
    pub(crate) profile: talos_types::RouteActorProfile,
    fingerprint: String,
    source: ProofSource,
}

impl fmt::Debug for CurrentProofRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CurrentProofRef")
            .field("fingerprint", &"[REDACTED]")
            .finish()
    }
}

impl CurrentProofRef {
    /// Bind a live [`AccessTokenLease`] and opaque proof fingerprint (e.g. token SHA-256 hex).
    /// Rejects unbacked default leases and empty fingerprints.
    pub fn from_access_token_lease(
        lease: AccessTokenLease,
        proof_fingerprint: impl Into<String>,
    ) -> Result<Self, GrantAuthorityError> {
        let fingerprint = proof_fingerprint.into();
        ensure(
            !fingerprint.trim().is_empty() && lease.is_live(),
            RouteFailureKind::Unauthenticated,
            "Live proof evidence is required.",
        )?;
        let validity = lease.validity().map_err(|_| {
            err(
                RouteFailureKind::Unauthenticated,
                "Live lease is unavailable.",
            )
        })?;
        Ok(Self {
            fingerprint,
            profile: talos_types::RouteActorProfile {
                username: None,
                role: validity.role,
                user_type: validity.user_type,
            },
            source: ProofSource::AccessTokenLease(lease),
        })
    }

    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    pub(crate) fn token_expiration(&self) -> talos_error::TalosResult<Option<i64>> {
        let ProofSource::AccessTokenLease(lease) = &self.source;
        Ok(lease
            .validity()?
            .expires_at_ms
            .map(|ms| ms.div_euclid(1000)))
    }

    // Round the absolute deadline down once. Rounding the remaining duration
    // first would discard every newly verified one-second lease.
    pub(crate) fn validity_deadline(
        lease: &AccessTokenLease,
    ) -> talos_error::TalosResult<(talos_auth::AccessTokenValidity, i64)> {
        let checked_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        let validity = lease.validity()?;
        let deadline = checked_at.saturating_add(validity.remaining_validity);
        let seconds = i64::try_from(deadline.as_secs()).unwrap_or(i64::MAX);
        Ok((validity, seconds))
    }

    pub(crate) fn verify_current(
        &self,
        now_secs: i64,
        expected_account_id: &str,
    ) -> Result<i64, RouteFailureKind> {
        match &self.source {
            ProofSource::AccessTokenLease(lease) => {
                let (validity, mut deadline) =
                    Self::validity_deadline(lease).map_err(|e| match e.error_code() {
                        ErrorCode::ServiceUnavailable => RouteFailureKind::FreshnessExpired,
                        ErrorCode::PermissionDenied => RouteFailureKind::AccessRevoked,
                        _ => RouteFailureKind::Unauthenticated,
                    })?;
                if validity.auth_disabled
                    || validity.user_id != expected_account_id
                    || validity.role != self.profile.role
                    || validity.user_type != self.profile.user_type
                {
                    return Err(RouteFailureKind::AccessRevoked);
                }
                if deadline <= now_secs {
                    return Err(RouteFailureKind::FreshnessExpired);
                }
                if let Some(expires_at_ms) = validity.expires_at_ms {
                    let token_expiry = expires_at_ms.div_euclid(1000);
                    if token_expiry <= now_secs {
                        return Err(RouteFailureKind::Unauthenticated);
                    }
                    deadline = deadline.min(token_expiry);
                }
                Ok(deadline)
            }
        }
    }
}

pub struct IssueGrantInput {
    pub issuer: String,
    pub account_id: String,
    pub actor_id: String,
    pub audience: String,
    pub computer_id: String,
    pub proof: CurrentProofRef,
    pub resolved_route: ResolvedRouteBinding,
    pub host_lease: LiveHostLease,
    pub request: IssueRouteGrantRequest,
}

impl IssueGrantInput {
    pub(crate) fn validate_principals(&self) -> Result<(), GrantAuthorityError> {
        let non_empty = ![
            self.issuer.as_str(),
            &self.account_id,
            &self.actor_id,
            &self.audience,
            &self.computer_id,
        ]
        .iter()
        .any(|v| v.trim().is_empty());
        ensure(
            non_empty,
            RouteFailureKind::MalformedDiscovery,
            "Grant principal fields must not be empty.",
        )
    }

    pub(crate) fn into_claims(
        self,
        grant_id: String,
        authority_epoch: String,
        deployment_revision: u64,
        authorization_generation: u64,
        issued_at: i64,
        expires_at: i64,
    ) -> Result<(RouteGrantClaims, CurrentProofRef), GrantAuthorityError> {
        let claims = RouteGrantClaims {
            grant_id,
            issuer: self.issuer,
            account_id: self.account_id,
            actor_id: self.actor_id,
            device_key_id: self.request.device_key_id,
            allowed_operations: self.request.operations,
            target_session_id: self.request.target_session_id,
            audience: self.audience,
            binding: AuthorityBinding {
                computer_id: self.computer_id,
                host_incarnation: self.request.host_incarnation,
                authority_epoch,
                deployment_revision,
                binding_revision: self.request.binding_revision,
            },
            route_kind: self.request.kind,
            route_id: self.request.route_id,
            origin: self.request.origin,
            authorization_generation,
            issued_at,
            expires_at,
        };
        claims.validate()?;
        Ok((claims, self.proof))
    }
}

pub struct RedeemGrantInput {
    pub lease_hash: [u8; 32],
    pub host_lease: LiveHostLease,
    pub current_route: Option<ResolvedRouteBinding>,
    pub request: RedeemRouteGrantRequest,
}

impl RedeemGrantInput {
    pub(crate) fn matches_claims(&self, c: &RouteGrantClaims) -> bool {
        c.binding.computer_id == self.host_lease.computer_id
            && c.account_id == self.host_lease.owner_user_id
            && c.binding.host_incarnation == self.host_lease.host_incarnation
            && c.binding.authority_epoch == self.request.authority_epoch
            && c.binding.deployment_revision == self.request.deployment_revision
            && c.binding.binding_revision == self.request.binding_revision
            && c.route_id == self.request.route_id
            && c.route_kind == self.request.route_kind
            && c.origin == self.request.origin
            && c.device_key_id == self.request.device_key_id
    }
}

pub struct SyncAuthorizationInput {
    pub host_lease: LiveHostLease,
    pub request: AuthorizationSyncRequest,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_redeem_response(
    decision_id: String,
    claims: &RouteGrantClaims,
    authorization_generation: u64,
    decision_sequence: u64,
    proof_expires_at: i64,
    lease_expires_at: i64,
    session_expires_at: i64,
    now: i64,
) -> Result<RedeemRouteGrantResponse, GrantAuthorityError> {
    let response = RedeemRouteGrantResponse {
        access_scope: None,
        actor_profile: None,
        decision_id,
        issuer: claims.issuer.clone(),
        account_id: claims.account_id.clone(),
        actor_id: claims.actor_id.clone(),
        device_key_id: claims.device_key_id.clone(),
        target_session_id: claims.target_session_id.clone(),
        allowed_operations: claims.allowed_operations.clone(),
        binding: claims.binding.clone(),
        route_kind: claims.route_kind,
        route_id: claims.route_id.clone(),
        origin: claims.origin.clone(),
        authorization_generation,
        decision_sequence,
        proof_expires_at,
        lease_expires_at,
        session_expires_at,
    };
    response.validate(now)?;
    Ok(response)
}

pub(crate) fn err(kind: RouteFailureKind, msg: &'static str) -> GrantAuthorityError {
    GrantAuthorityError::new(kind, msg)
}

pub(crate) fn ensure(
    cond: bool,
    kind: RouteFailureKind,
    msg: &'static str,
) -> Result<(), GrantAuthorityError> {
    cond.then_some(()).ok_or_else(|| err(kind, msg))
}

pub(crate) fn valid_now(now: i64) -> Result<i64, GrantAuthorityError> {
    ensure(
        now > 0,
        RouteFailureKind::FreshnessExpired,
        "Authority clock is invalid.",
    )?;
    Ok(now)
}

pub(crate) fn sha256_bytes(input: &[u8]) -> [u8; 32] {
    Sha256::digest(input).into()
}

pub(crate) fn random_opaque_token(num_bytes: usize) -> String {
    let mut bytes = vec![0u8; num_bytes];
    rand::thread_rng().fill_bytes(&mut bytes);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}
