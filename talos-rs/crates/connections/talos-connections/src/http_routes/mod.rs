//! Opt-in authenticated Control HTTP endpoints for feat-075 Computer routes.
//!
//! Mounted only when `ConnectionsConfig::public_forwarder` is explicitly set.
//! Preserves P9 Native defaults when unset.

mod client;
pub(crate) mod devices;
mod host;
pub(crate) mod response;

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use axum::http::HeaderMap;
use axum::routing::{delete, post};
use axum::Router;
use base64::Engine;
use sha2::{Digest, Sha256};
use talos_auth::RequestIdentity;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::computer_routes::{
    DirectEndpointPublication, PublicForwarderKind, RouteEndpointDescriptor, RouteKind,
    RouteOperation, RouteReadiness, PATH_CLIENT_ROUTE_READINESS, PATH_HOST_AUTHORIZATION_SYNC,
    PATH_HOST_GRANT_REDEEM, PATH_HOST_ROUTE_STATE,
};

use crate::control::{
    CurrentProofRef, GrantAuthority, GrantAuthorityError, GrantAuthorityLimits,
    ResolvedRouteBinding,
};
use crate::http::{extract_bearer_token, ConnectionsConfig, ConnectionsServer};
use crate::provisioning::{TunnelLifecycleManager, TunnelReadiness};
use tokio_util::sync::CancellationToken;

/// Explicit opt-in header marking a negotiated Native request after a LAN Direct miss.
/// Legacy P9 Native requests omit this header and remain unaffected.
pub const HEADER_NEGOTIATED_NATIVE_FALLBACK: &str = "x-talos-route-fallback";

/// Explicit device key identifier header used for negotiated Native fallback and
/// `DELETE /v1/computers/{id}/demand/{demandId}` caller ownership checks.
pub const HEADER_DEVICE_KEY_ID: &str = "x-talos-device-key";

const DEFAULT_LOGOUT_PROOF_REVOCATION_TTL_SECS: i64 = 24 * 3600;

#[derive(Debug, Clone)]
pub(crate) struct PublishedHostState {
    pub(crate) host_incarnation: String,
    pub(crate) host_verification_key: String,
    pub(crate) host_key_ref: String,
    pub(crate) recovery_capable: bool,
    pub(crate) direct_endpoint: Option<DirectEndpointPublication>,
    pub(crate) tunnel_disconnected_rev: Option<u64>,
    pub(crate) lease_cancel: CancellationToken,
    pub(crate) incarnation_cancel: CancellationToken,
}

impl PublishedHostState {
    pub(crate) fn is_live(&self) -> bool {
        !self.lease_cancel.is_cancelled()
            && !self.incarnation_cancel.is_cancelled()
            && !self.host_incarnation.trim().is_empty()
            && !self.host_verification_key.trim().is_empty()
            && !self.host_key_ref.trim().is_empty()
    }

    pub(crate) fn has_live_direct_candidate(&self, now: i64) -> bool {
        self.direct_endpoint.as_ref().is_some_and(|direct| {
            direct.expires_at > now
                && direct.host_key_ref == self.host_key_ref
                && !direct.route_id.trim().is_empty()
                && !direct.origin.trim().is_empty()
                && !direct.capabilities.is_empty()
        })
    }
}

/// Read-locked in-memory Host route publication snapshot for O(1) directory
/// availability checks without per-Computer SQL or provider/network calls.
pub(crate) struct RouteAvailabilityGuard<'a> {
    public_forwarder: PublicForwarderKind,
    tunnel_lifecycle_active: bool,
    host_states: std::sync::RwLockReadGuard<'a, HashMap<String, PublishedHostState>>,
}

impl RouteAvailabilityGuard<'_> {
    pub(crate) fn is_host_selectable(&self, node_id: &str, now: i64) -> bool {
        let Some(state) = self.host_states.get(node_id) else {
            return false;
        };
        if !state.is_live() {
            return false;
        }
        if state.has_live_direct_candidate(now) {
            return true;
        }
        self.public_forwarder == PublicForwarderKind::Cloudflare
            && self.tunnel_lifecycle_active
            && state.tunnel_disconnected_rev.is_none()
    }
}

/// Control-plane route authority, host route-state registry, pilot device enrollment,
/// and optional Tunnel lifecycle integration.
pub struct RouteControl {
    access: Arc<devices::AccessCache>,
    pub(crate) device_proofs: Arc<crate::control::device_proof::DeviceProofs>,
    public_forwarder: PublicForwarderKind,
    issuer: String,
    audience: String,
    authority: GrantAuthority,
    commands: Arc<std::sync::Mutex<talos_types::computer_routes::ServerCommandFenceTable>>,
    tunnel_lifecycle: Option<Arc<TunnelLifecycleManager>>,
    host_states: RwLock<HashMap<String, PublishedHostState>>,
}

impl RouteControl {
    pub fn new(
        public_forwarder: PublicForwarderKind,
        issuer: impl Into<String>,
        audience: impl Into<String>,
        authority: GrantAuthority,
    ) -> Self {
        let issuer = normalize_issuer(&issuer.into());
        Self {
            public_forwarder,
            issuer,
            audience: audience.into(),
            authority,
            device_proofs: Default::default(),
            access: Default::default(),
            commands: Default::default(),
            tunnel_lifecycle: None,
            host_states: RwLock::new(HashMap::new()),
        }
    }

    pub fn default_for_forwarder(
        public_forwarder: PublicForwarderKind,
        issuer: impl Into<String>,
        audience: impl Into<String>,
    ) -> Self {
        Self::new(
            public_forwarder,
            issuer,
            audience,
            GrantAuthority::new(1, GrantAuthorityLimits::default()),
        )
    }

    #[must_use]
    pub fn with_tunnel_lifecycle(mut self, manager: Arc<TunnelLifecycleManager>) -> Self {
        self.tunnel_lifecycle = Some(manager);
        self
    }

    pub fn public_forwarder(&self) -> PublicForwarderKind {
        self.public_forwarder
    }

    pub fn issuer(&self) -> &str {
        &self.issuer
    }

    pub fn audience(&self) -> &str {
        &self.audience
    }

    pub fn authority(&self) -> &GrantAuthority {
        &self.authority
    }

    pub fn authority_epoch(&self) -> String {
        self.authority.authority_epoch()
    }

    pub fn deployment_revision(&self) -> u64 {
        self.authority.deployment_revision()
    }

    pub fn tunnel_lifecycle(&self) -> Option<&Arc<TunnelLifecycleManager>> {
        self.tunnel_lifecycle.as_ref()
    }

    /// Activate a device after authenticated enrollment or a legacy operator import.
    pub fn approve_device(
        &self,
        account_id: &str,
        device_key_id: &str,
    ) -> Result<u64, GrantAuthorityError> {
        self.authority
            .approve_device(&self.issuer, account_id, device_key_id)
    }

    /// Revoke a previously approved device across grants, sync, resolve, demand, and Native fallback.
    pub fn revoke_device(&self, account_id: &str, device_key_id: &str) -> u64 {
        self.authority
            .revoke_device(&self.issuer, account_id, device_key_id)
    }

    /// Advance the account authorization generation and invalidate all active grants/decisions.
    pub fn revoke_account(&self, account_id: &str) -> u64 {
        self.authority.revoke_account(&self.issuer, account_id)
    }

    /// Revoke a specific user proof fingerprint and invalidate associated grants/decisions.
    pub fn revoke_proof(&self, account_id: &str, proof_fingerprint: &str, until_secs: i64) {
        self.authority
            .revoke_proof(&self.issuer, account_id, proof_fingerprint, until_secs);
    }

    /// Invalidate user proof and account authorization immediately before awaiting Cloud logout.
    pub(crate) fn invalidate_for_logout(
        &self,
        identity: &RequestIdentity,
        raw_token: Option<&str>,
    ) {
        let now = chrono::Utc::now().timestamp();
        let until = now.saturating_add(DEFAULT_LOGOUT_PROOF_REVOCATION_TTL_SECS);
        if let Some(token) = raw_token.or(identity.access_token.as_deref()) {
            let fp = proof_fingerprint(token);
            self.revoke_proof(&identity.user_id, &fp, until);
        }
        self.revoke_account(&identity.user_id);
    }

    /// Fence a Computer's published route state and active incarnations on lease/status change.
    pub(crate) fn invalidate_computer(&self, computer_id: &str) {
        if let Some(prev) = self
            .host_states
            .write()
            .expect("host states lock")
            .remove(computer_id)
        {
            prev.incarnation_cancel.cancel();
        }
        self.authority
            .invalidate_computer_incarnation(computer_id, None);
    }

    /// Fence and enqueue durable Tunnel unlink cleanup when a Computer is deleted.
    /// Propagates persistence/cleanup errors so deletion never silently leaves a Tunnel active.
    pub(crate) async fn unlink_computer(
        &self,
        owner_user_id: &str,
        computer_id: &str,
    ) -> TalosResult<()> {
        self.invalidate_computer(computer_id);
        if self.public_forwarder == PublicForwarderKind::Cloudflare {
            if let Some(mgr) = self.tunnel_lifecycle.as_ref() {
                let _ = mgr.fence_and_unlink(owner_user_id, computer_id).await?;
            }
        }
        Ok(())
    }

    /// Enforce current account, proof, and device policy for negotiated Native fallback
    /// after a LAN Direct reachability miss.
    pub(crate) async fn enforce_native_fallback_policy(
        &self,
        server: &ConnectionsServer,
        headers: &HeaderMap,
        identity: &RequestIdentity,
    ) -> TalosResult<()> {
        let marker =
            single_header_value(headers, HEADER_NEGOTIATED_NATIVE_FALLBACK)?.ok_or_else(|| {
                TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Negotiated Native fallback marker header is invalid.",
                )
            })?;
        if !matches!(marker, "lan-miss" | "native") {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Unsupported negotiated Native fallback marker value.",
            ));
        }
        let device_key_id = single_header_value(headers, HEADER_DEVICE_KEY_ID)?
            .filter(|v| !v.is_empty())
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::PermissionDenied,
                    "Negotiated Native fallback requires an approved device key.",
                )
            })?;
        let (_proof, _expires_at) = self
            .verify_user_proof_and_device(server, headers, identity, device_key_id)
            .await?;
        Ok(())
    }

    pub(crate) fn check_device_approved(
        &self,
        account_id: &str,
        device_key_id: &str,
    ) -> TalosResult<()> {
        self.authority
            .verify_device_approved(&self.issuer, account_id, device_key_id)
            .map(|_| ())
            .map_err(TalosError::from)
    }

    pub(crate) fn is_proof_revoked(&self, fingerprint: &str) -> bool {
        self.authority.is_proof_revoked(fingerprint)
    }

    pub(crate) fn verify_live_proof(
        &self,
        server: &ConnectionsServer,
        headers: &HeaderMap,
        identity: &RequestIdentity,
    ) -> TalosResult<(CurrentProofRef, i64)> {
        if identity.auth_disabled || identity.user_id.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Authentication is required.",
            ));
        }
        let token = extract_bearer_token(headers)?;
        let fp = proof_fingerprint(token);
        let now = chrono::Utc::now().timestamp();
        if self.is_proof_revoked(&fp) {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Authentication proof has been revoked.",
            ));
        }
        let lease = server.auth().retain_access_token(token)?;
        let (validity, mut proof_expires_at) =
            CurrentProofRef::validity_deadline(&lease).map_err(|e| match e.error_code() {
                ErrorCode::PermissionDenied => e,
                _ => TalosError::new(
                    ErrorCode::Unauthenticated,
                    "Live user authentication proof is required.",
                ),
            })?;
        if validity.auth_disabled || validity.user_id != identity.user_id {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Authentication proof does not match the current account.",
            ));
        }
        if proof_expires_at <= now {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Authentication proof has expired.",
            ));
        }
        if let Some(expires_at_ms) = validity.expires_at_ms {
            let token_expiry = expires_at_ms.div_euclid(1000);
            if token_expiry <= now {
                return Err(TalosError::new(
                    ErrorCode::Unauthenticated,
                    "Authentication proof has expired.",
                ));
            }
            proof_expires_at = proof_expires_at.min(token_expiry);
        }
        let mut proof_ref = CurrentProofRef::from_access_token_lease(lease, fp)?;
        if proof_ref.profile.role != identity.role
            || proof_ref.profile.user_type != identity.user_type
        {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "User privileges changed during authorization.",
            ));
        }
        proof_ref.profile.username.clone_from(&identity.username);
        Ok((proof_ref, proof_expires_at))
    }

    pub(crate) async fn verify_user_proof_and_device(
        &self,
        server: &ConnectionsServer,
        headers: &HeaderMap,
        identity: &RequestIdentity,
        device_key_id: &str,
    ) -> TalosResult<(CurrentProofRef, i64)> {
        let proof = self.verify_live_proof(server, headers, identity)?;
        self.verify_device_binding(server, &identity.user_id, device_key_id, &proof.0)
            .await?;
        self.check_device_approved(&identity.user_id, device_key_id)?;
        Ok(proof)
    }

    pub(crate) fn availability_guard(&self) -> RouteAvailabilityGuard<'_> {
        RouteAvailabilityGuard {
            public_forwarder: self.public_forwarder,
            tunnel_lifecycle_active: self.tunnel_lifecycle.is_some(),
            host_states: self.host_states.read().expect("host states lock"),
        }
    }

    pub(crate) fn host_state_snapshot(&self, computer_id: &str) -> Option<PublishedHostState> {
        self.host_states
            .read()
            .expect("host states lock")
            .get(computer_id)
            .filter(|state| {
                !state.lease_cancel.is_cancelled() && !state.incarnation_cancel.is_cancelled()
            })
            .cloned()
    }

    /// Return the currently published `(host_key_ref, host_verification_key, recovery_capable)`
    /// for a Computer's active incarnation, if any.
    pub fn published_host_key(&self, computer_id: &str) -> Option<(String, String, bool)> {
        self.host_state_snapshot(computer_id)
            .map(|s| (s.host_key_ref, s.host_verification_key, s.recovery_capable))
    }

    pub(crate) async fn resolve_active_alternate_binding(
        &self,
        owner_user_id: &str,
        computer_id: &str,
        host_incarnation: &str,
        lease_expires_at: i64,
        route_id: &str,
        route_kind: RouteKind,
    ) -> TalosResult<Option<ResolvedRouteBinding>> {
        let now = chrono::Utc::now().timestamp();
        let Some(host_state) = self.host_state_snapshot(computer_id) else {
            return Ok(None);
        };
        if host_state.host_incarnation != host_incarnation {
            return Ok(None);
        }
        let deployment_revision = self.authority.deployment_revision();
        match route_kind {
            RouteKind::Native => Ok(None),
            RouteKind::Direct => {
                let Some(direct) = host_state.direct_endpoint else {
                    return Ok(None);
                };
                if direct.route_id != route_id || direct.expires_at <= now {
                    return Ok(None);
                }
                let descriptor = RouteEndpointDescriptor {
                    route_id: direct.route_id,
                    kind: RouteKind::Direct,
                    revision: direct.listener_revision,
                    host_incarnation: host_state.host_incarnation,
                    capabilities: direct.capabilities,
                    expires_at: direct.expires_at.min(lease_expires_at),
                    origin: Some(direct.origin),
                    host_key_ref: Some(direct.host_key_ref),
                };
                Ok(Some(ResolvedRouteBinding {
                    descriptor,
                    binding_revision: direct.listener_revision,
                    deployment_revision,
                }))
            }
            RouteKind::Tunnel => {
                if self.public_forwarder != PublicForwarderKind::Cloudflare {
                    return Ok(None);
                }
                let Some(mgr) = self.tunnel_lifecycle.as_ref() else {
                    return Ok(None);
                };
                match mgr
                    .describe_binding(owner_user_id, computer_id, false)
                    .await?
                {
                    TunnelReadiness::Ready {
                        revision,
                        allocation_id,
                        hostname,
                        connector_incarnation,
                    } if allocation_id == route_id
                        && connector_incarnation == host_incarnation
                        && host_state.tunnel_disconnected_rev != Some(revision) =>
                    {
                        let descriptor = RouteEndpointDescriptor {
                            route_id: allocation_id,
                            kind: RouteKind::Tunnel,
                            revision,
                            host_incarnation: host_state.host_incarnation,
                            capabilities: RouteOperation::SUPPORTED.to_vec(),
                            expires_at: lease_expires_at,
                            origin: Some(format!("https://{hostname}")),
                            host_key_ref: Some(host_state.host_key_ref),
                        };
                        Ok(Some(ResolvedRouteBinding {
                            descriptor,
                            binding_revision: revision,
                            deployment_revision,
                        }))
                    }
                    _ => Ok(None),
                }
            }
        }
    }
}

pub(crate) fn normalize_issuer(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "talos-cloud".to_owned();
    }
    if let Ok(parsed) = url::Url::parse(trimmed) {
        if matches!(parsed.scheme(), "http" | "https")
            && parsed.has_host()
            && parsed.username().is_empty()
            && parsed.password().is_none()
            && parsed.query().is_none()
            && parsed.fragment().is_none()
        {
            let origin = parsed.origin().ascii_serialization();
            let path = parsed.path().trim_end_matches('/');
            return if path.is_empty() {
                origin
            } else {
                format!("{origin}{path}")
            };
        }
    }
    trimmed.to_owned()
}

fn resolve_issuer(config: &ConnectionsConfig) -> String {
    let raw = config
        .auth_issuer
        .as_deref()
        .or(config.cloud_auth_url.as_deref())
        .unwrap_or("talos-cloud");
    normalize_issuer(raw)
}

pub(crate) fn initial_route_control(config: &ConnectionsConfig) -> Option<Arc<RouteControl>> {
    let forwarder = config.public_forwarder?;
    let issuer = resolve_issuer(config);
    let audience = config
        .public_origin
        .clone()
        .unwrap_or_else(|| "talos-connections".to_owned());
    Some(Arc::new(RouteControl::default_for_forwarder(
        forwarder, issuer, audience,
    )))
}

impl ConnectionsServer {
    pub fn route_control(&self) -> Option<Arc<RouteControl>> {
        self.route_control
            .read()
            .expect("route control lock")
            .clone()
    }

    pub fn with_route_control(self, control: Arc<RouteControl>) -> TalosResult<Self> {
        if self.config().public_forwarder != Some(control.public_forwarder()) {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Injected RouteControl public_forwarder does not match ConnectionsConfig::public_forwarder.",
            ));
        }
        *self.route_control.write().expect("route control lock") = Some(control);
        Ok(self)
    }

    #[must_use]
    pub fn with_grant_authority(self, authority: GrantAuthority) -> Self {
        if let Some(forwarder) = self.config().public_forwarder {
            let current = self.route_control();
            let issuer = current
                .as_ref()
                .map(|c| c.issuer().to_owned())
                .unwrap_or_else(|| resolve_issuer(self.config()));
            let audience = current
                .as_ref()
                .map(|c| c.audience().to_owned())
                .or_else(|| self.config().public_origin.clone())
                .unwrap_or_else(|| "talos-connections".to_owned());
            let mut next = RouteControl::new(forwarder, issuer, audience, authority);
            if let Some(mgr) = current.as_ref().and_then(|c| c.tunnel_lifecycle().cloned()) {
                next = next.with_tunnel_lifecycle(mgr);
            }
            *self.route_control.write().expect("route control lock") = Some(Arc::new(next));
        }
        self
    }

    #[must_use]
    pub fn with_tunnel_lifecycle(self, manager: Arc<TunnelLifecycleManager>) -> Self {
        if let Some(current) = self.route_control() {
            let next = RouteControl {
                public_forwarder: current.public_forwarder,
                issuer: current.issuer.clone(),
                audience: current.audience.clone(),
                authority: current.authority.clone(),
                device_proofs: current.device_proofs.clone(),
                access: current.access.clone(),
                commands: current.commands.clone(),
                tunnel_lifecycle: Some(manager),
                host_states: RwLock::new(
                    current
                        .host_states
                        .read()
                        .expect("host states lock")
                        .clone(),
                ),
            };
            *self.route_control.write().expect("route control lock") = Some(Arc::new(next));
        }
        self
    }

    /// Explicitly enroll and approve a device for pilot/local demo operation.
    #[must_use]
    pub fn with_pilot_approved_device(
        self,
        account_id: impl AsRef<str>,
        device_key_id: impl AsRef<str>,
    ) -> Self {
        if let Some(control) = self.route_control() {
            let _ = control.approve_device(account_id.as_ref(), device_key_id.as_ref());
        }
        self
    }
}

/// Mount all authenticated v1 Computer-route Control endpoints onto the Control router.
pub(crate) fn mount_routes(
    router: Router<Arc<ConnectionsServer>>,
) -> Router<Arc<ConnectionsServer>> {
    router
        .route("/v1/connections/devices", axum::routing::get(devices::list))
        .route(
            "/v1/connections/devices/:device_key_id",
            delete(devices::revoke),
        )
        .route(PATH_HOST_ROUTE_STATE, post(host::route_state_handler))
        .route(
            PATH_HOST_AUTHORIZATION_SYNC,
            post(host::authorization_sync_handler),
        )
        .route(PATH_HOST_GRANT_REDEEM, post(host::redeem_grant_handler))
        .route(
            PATH_CLIENT_ROUTE_READINESS,
            post(client::route_readiness_handler),
        )
        .route(
            "/v1/computers/:node_id/resolve",
            post(client::resolve_route_handler),
        )
        .route(
            "/v1/computers/:node_id/demand",
            post(client::acquire_demand_handler),
        )
        .route(
            "/v1/computers/:node_id/demand/:demand_id",
            delete(client::release_demand_handler),
        )
        .route(
            "/v1/computers/:node_id/grants",
            post(client::issue_grant_handler),
        )
}

pub(crate) fn pilot_operations() -> Vec<RouteOperation> {
    vec![
        RouteOperation::SessionHistoryRead,
        RouteOperation::SessionEventsSubscribe,
        RouteOperation::SessionTimelineRecoveryRead,
    ]
}

pub(crate) fn map_tunnel_readiness(readiness: &TunnelReadiness) -> RouteReadiness {
    match readiness {
        TunnelReadiness::Wakeable => RouteReadiness::Wakeable,
        TunnelReadiness::Starting { .. } => RouteReadiness::Starting,
        TunnelReadiness::Ready { .. } => RouteReadiness::Ready,
        TunnelReadiness::Draining { .. } => RouteReadiness::Draining,
        TunnelReadiness::Unavailable => RouteReadiness::Unavailable,
    }
}

pub(crate) fn proof_fingerprint(token: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(token.as_bytes()))
}

pub(crate) fn single_header_value<'a>(
    headers: &'a HeaderMap,
    name: &str,
) -> TalosResult<Option<&'a str>> {
    let mut values = headers.get_all(name).iter();
    let Some(first) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Duplicate routing header is not allowed.",
        ));
    }
    let text = first
        .to_str()
        .map_err(|_| {
            TalosError::new(
                ErrorCode::InvalidRequest,
                "Header value is not valid UTF-8.",
            )
        })?
        .trim();
    Ok(Some(text))
}
