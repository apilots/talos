//! Serialized Host remote session state, authorization, expiry and activity counts.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use talos_types::computer_routes::{AuthorityBinding, RouteFailureKind, RouteKind, RouteOperation};
use talos_types::ConnectionAuth;
use tokio::sync::Notify;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::connections_session::ConnectionLeaseUpdate;

use super::reconcile::StagedSnapshot;
use super::{
    AuthorizeOperationRequest, HostAuthorityContext, RemoteSessionConfig, RemoteSessionError,
    VerifiedRemotePrincipal,
};

#[derive(Clone)]
pub(super) struct ActiveLease {
    pub auth: ConnectionAuth,
    pub owner_user_id: String,
    pub lease_expires_at: i64,
    pub lease_deadline: Instant,
}

pub(super) struct RedeemedDecision {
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
    pub decision_sequence: u64,
    pub hard_session_cap: Instant,
    pub session_deadline: Instant,
    pub proof_deadline: Instant,
    pub lease_deadline: Instant,
    pub session_expires_at: i64,
}

pub(super) struct CoverageProof {
    pub covered_sequence: u64,
    pub current_generation: u64,
    pub freshness_deadline: Instant,
    pub proof_deadline: Instant,
    pub lease_deadline: Instant,
    pub session_deadline: Instant,
    pub session_expires_at: i64,
}

pub(super) struct PendingEntry {
    pub route_id: String,
    pub route_kind: RouteKind,
    pub binding_revision: u64,
    pub deployment_revision: u64,
    pub authority_epoch: String,
    pub host_incarnation: String,
    pub decision: Option<RedeemedDecision>,
    pub coverage: Option<CoverageProof>,
    pub cancel: CancellationToken,
    pub cancel_reason: Option<RemoteSessionError>,
    pub notify: Arc<Notify>,
    pub pending_deadline: Instant,
}

pub(super) struct LiveSessionEntry {
    pub decision_id: String,
    pub session_token: String,
    pub principal: VerifiedRemotePrincipal,
    pub decision_sequence: u64,
    pub hard_session_cap: Instant,
    pub session_deadline: Instant,
    pub proof_deadline: Instant,
    pub lease_deadline: Instant,
    pub freshness_deadline: Instant,
    pub cancel: CancellationToken,
    pub in_flight_ops: u32,
}

impl LiveSessionEntry {
    pub(super) fn effective_deadline(&self) -> Instant {
        self.freshness_deadline
            .min(self.hard_session_cap)
            .min(self.session_deadline)
            .min(self.proof_deadline)
            .min(self.lease_deadline)
    }
}

pub(super) struct RegistryState {
    pub(super) config: RemoteSessionConfig,
    pub(super) computer_id: String,
    pub(super) host_incarnation: String,
    pub(super) authority_epoch: String,
    pub(super) deployment_revision: u64,
    pub(super) lease: Option<ActiveLease>,
    pub(super) requires_fresh_authority: bool,
    pub(super) last_applied_sequence: u64,
    pub(super) last_snapshot_revision: u64,
    pub(super) activity_generation: u64,
    pub(super) wake_generation: u64,
    pub(super) requires_wake_reconciliation: bool,
    pub(super) needs_immediate_sync: bool,
    pub(super) next_periodic_sync_at: Option<Instant>,
    pub(super) pending: HashMap<String, PendingEntry>,
    pub(super) live: HashMap<String, LiveSessionEntry>,
    pub(super) min_valid_generation_by_account: HashMap<String, u64>,
    pub(super) min_valid_generation_by_device: HashMap<(String, String), u64>,
    pub(super) retired_bindings: HashMap<(String, RouteKind), u64>,
    pub(super) revoked_decisions: HashMap<String, Instant>,
    pub(super) cancelled_pending: HashMap<String, Instant>,
    pub(super) staged_snapshot: Option<StagedSnapshot>,
}

impl RegistryState {
    pub(super) fn new(
        authority: HostAuthorityContext,
        config: RemoteSessionConfig,
        now_mono: Instant,
        now_unix: i64,
    ) -> Self {
        let config = config.clamped();
        let lease = authority
            .lease
            .and_then(|l| build_active_lease(l, now_mono, now_unix, config.clock_uncertainty));
        let requires_fresh_authority = lease.is_none();
        Self {
            config,
            computer_id: authority.computer_id,
            host_incarnation: authority.host_incarnation,
            authority_epoch: authority.authority_epoch,
            deployment_revision: authority.deployment_revision,
            lease,
            requires_fresh_authority,
            last_applied_sequence: 0,
            last_snapshot_revision: 0,
            // Zero is reserved for an absent activity report. A fresh listener is idle.
            activity_generation: 1,
            wake_generation: 0,
            requires_wake_reconciliation: false,
            needs_immediate_sync: false,
            next_periodic_sync_at: None,
            pending: HashMap::new(),
            live: HashMap::new(),
            min_valid_generation_by_account: HashMap::new(),
            min_valid_generation_by_device: HashMap::new(),
            retired_bindings: HashMap::new(),
            revoked_decisions: HashMap::new(),
            cancelled_pending: HashMap::new(),
            staged_snapshot: None,
        }
    }

    pub(super) fn update_authority(
        &mut self,
        authority: HostAuthorityContext,
        now_mono: Instant,
        now_unix: i64,
    ) -> bool {
        let incarnation_changed = self.computer_id != authority.computer_id
            || self.host_incarnation != authority.host_incarnation;
        let changed = incarnation_changed
            || self.authority_epoch != authority.authority_epoch
            || self.deployment_revision != authority.deployment_revision;

        if self.requires_fresh_authority && !incarnation_changed {
            // Fence revival until a fresh Host incarnation is established.
            self.lease = None;
            return false;
        }

        if changed || self.requires_fresh_authority {
            self.computer_id = authority.computer_id;
            self.host_incarnation = authority.host_incarnation;
            self.authority_epoch = authority.authority_epoch;
            self.deployment_revision = authority.deployment_revision;
            self.cancel_all(err(
                RouteFailureKind::StaleAuthorityEpoch,
                "Host authority changed.",
            ));
            self.reset_authority_watermarks();
            self.wake_generation = self.wake_generation.saturating_add(1);
            self.requires_wake_reconciliation = false;
            let next_lease = authority.lease.and_then(|l| {
                build_active_lease(l, now_mono, now_unix, self.config.clock_uncertainty)
            });
            self.requires_fresh_authority = next_lease.is_none();
            self.lease = next_lease;
            return !self.requires_fresh_authority && self.lease.is_some();
        }

        self.update_lease(authority.lease, now_mono, now_unix);
        !self.requires_fresh_authority && self.lease.is_some()
    }

    pub(super) fn update_lease(
        &mut self,
        lease: Option<ConnectionLeaseUpdate>,
        now_mono: Instant,
        now_unix: i64,
    ) {
        // Evict expired leases and sessions first so a renewal can never revive
        // an already-expired lease or session.
        self.evict_expired(now_mono);
        if self.requires_fresh_authority {
            self.lease = None;
            return;
        }
        match lease
            .and_then(|l| build_active_lease(l, now_mono, now_unix, self.config.clock_uncertainty))
        {
            Some(active) => {
                if self
                    .lease
                    .as_ref()
                    .is_some_and(|current| same_lease_identity(current, &active))
                {
                    let new_deadline = active.lease_deadline;
                    self.lease = Some(active);
                    // Authenticated renewal of the same lease advances only lease_deadline
                    // for still-live, non-expired sessions.
                    for session in self.live.values_mut() {
                        if !session.cancel.is_cancelled() && session.effective_deadline() > now_mono
                        {
                            session.lease_deadline = new_deadline;
                        }
                    }
                } else {
                    // Lease rotation (node/token/owner change) fences the old incarnation.
                    self.fence_lease(err(
                        RouteFailureKind::LeaseUnavailableOrExpired,
                        "Host lease rotated; fresh incarnation authority required.",
                    ));
                }
            }
            None => {
                self.fence_lease(err(
                    RouteFailureKind::LeaseUnavailableOrExpired,
                    "Host lease is unavailable or expired.",
                ));
            }
        }
    }

    pub(super) fn fence_lease(&mut self, reason: RemoteSessionError) {
        self.lease = None;
        self.requires_fresh_authority = true;
        self.cancel_all(reason);
        self.reset_authority_watermarks();
    }

    pub(super) fn reset_authority_watermarks(&mut self) {
        self.last_applied_sequence = 0;
        self.last_snapshot_revision = 0;
        self.min_valid_generation_by_account.clear();
        self.min_valid_generation_by_device.clear();
        self.retired_bindings.clear();
        self.revoked_decisions.clear();
        self.cancelled_pending.clear();
        self.staged_snapshot = None;
        self.needs_immediate_sync = false;
        self.next_periodic_sync_at = None;
    }

    pub(super) fn mark_wake_reconciliation_required(&mut self, now_mono: Instant, now_unix: i64) {
        self.wake_generation = self.wake_generation.saturating_add(1);
        self.requires_wake_reconciliation = true;
        self.staged_snapshot = None;
        // Cancel all pre-suspend pending and live streams unconditionally so
        // stalled monotonic clocks across suspend cannot keep streams alive.
        self.cancel_all(err(
            RouteFailureKind::FreshnessExpired,
            "Host resumed from suspend; pre-suspend sessions cancelled.",
        ));
        if let Some(lease) = self.lease.as_mut() {
            match conservative_wall_deadline(
                now_mono,
                now_unix,
                lease.lease_expires_at,
                self.config.clock_uncertainty,
            ) {
                Ok(wall_deadline) => {
                    lease.lease_deadline = lease.lease_deadline.min(wall_deadline);
                    self.needs_immediate_sync = true;
                }
                Err(_) => {
                    self.fence_lease(err(
                        RouteFailureKind::LeaseUnavailableOrExpired,
                        "Host lease expired while suspended.",
                    ));
                }
            }
        }
    }

    pub(super) fn authorize_request(
        &mut self,
        request: AuthorizeOperationRequest<'_>,
        now_mono: Instant,
    ) -> Result<(VerifiedRemotePrincipal, CancellationToken, Instant), RemoteSessionError> {
        self.evict_expired(now_mono);
        if request.route_kind == RouteKind::Native {
            return Err(err(
                RouteFailureKind::ConflictingRouteMode,
                "Restricted route session cannot authorize Native requests.",
            ));
        }
        if self.requires_wake_reconciliation {
            return Err(err(
                RouteFailureKind::FreshnessExpired,
                "Host requires fresh authorization sync after wake.",
            ));
        }
        let owner_user_id = self.active_lease(now_mono)?.owner_user_id.clone();

        let session = self.live.get_mut(request.route_session_id).ok_or_else(|| {
            err(
                RouteFailureKind::Unauthenticated,
                "Route session is unknown, closed or expired.",
            )
        })?;
        if !constant_time_eq(
            session.session_token.as_bytes(),
            request.session_token.as_bytes(),
        ) {
            return Err(err(
                RouteFailureKind::Unauthenticated,
                "Route session token mismatch.",
            ));
        }
        let deadline = session.effective_deadline();
        if session.cancel.is_cancelled() || deadline <= now_mono {
            return Err(err(
                RouteFailureKind::FreshnessExpired,
                "Route session has expired or been revoked.",
            ));
        }
        let p = &session.principal;
        if p.account_id != owner_user_id || p.actor_id != owner_user_id {
            return Err(err(
                RouteFailureKind::AccessDenied,
                "Route session principal does not match active Host lease owner.",
            ));
        }
        if p.binding.authority_epoch != self.authority_epoch
            || p.binding.host_incarnation != self.host_incarnation
            || p.binding.deployment_revision != self.deployment_revision
        {
            return Err(err(
                RouteFailureKind::StaleAuthorityEpoch,
                "Route session authority binding is stale.",
            ));
        }
        if p.route_kind != request.route_kind
            || p.route_id != request.route_id
            || p.origin != request.origin
            || p.device_key_id != request.device_key_id
            || p.target_session_id != request.target_session_id
        {
            return Err(err(
                RouteFailureKind::OriginOrPeerMismatch,
                "Request binding does not match route session.",
            ));
        }
        if !p.allowed_operations.contains(&request.operation) {
            return Err(err(
                RouteFailureKind::OperationNotAllowed,
                "Requested operation is outside the scoped session allowlist.",
            ));
        }
        session.in_flight_ops = session.in_flight_ops.saturating_add(1);
        Ok((p.clone(), session.cancel.child_token(), deadline))
    }

    pub(super) fn release_in_flight_op(&mut self, route_session_id: &str) {
        if let Some(session) = self.live.get_mut(route_session_id) {
            session.in_flight_ops = session.in_flight_ops.saturating_sub(1);
        }
    }

    pub(super) fn close_session(&mut self, route_session_id: &str) -> bool {
        let Some(session) = self.live.remove(route_session_id) else {
            return false;
        };
        session.cancel.cancel();
        self.bump_activity_generation();
        if !self.has_active_work() {
            self.next_periodic_sync_at = None;
            self.staged_snapshot = None;
        }
        true
    }

    pub(super) fn has_active_work(&self) -> bool {
        self.pending.values().any(|p| !p.cancel.is_cancelled())
            || self.live.values().any(|s| !s.cancel.is_cancelled())
    }

    pub(super) fn cancel_all(&mut self, error: RemoteSessionError) {
        let mut changed = false;
        for pending in self.pending.values_mut() {
            if !pending.cancel.is_cancelled() {
                pending.cancel_reason = Some(error.clone());
                pending.cancel.cancel();
                pending.notify.notify_waiters();
                changed = true;
            }
        }
        for (_, session) in self.live.drain() {
            session.cancel.cancel();
            changed = true;
        }
        if changed {
            self.bump_activity_generation();
        }
    }

    pub(super) fn cancel_pending_entry(&mut self, pending_id: &str, error: RemoteSessionError) {
        if let Some(entry) = self.pending.get_mut(pending_id) {
            if entry.cancel_reason.is_none() {
                entry.cancel_reason = Some(error);
            }
            entry.cancel.cancel();
            entry.notify.notify_waiters();
        }
    }

    pub(super) fn take_pending_cancellation_error(
        &mut self,
        pending_id: &str,
    ) -> RemoteSessionError {
        self.pending
            .get_mut(pending_id)
            .and_then(|e| e.cancel_reason.take())
            .unwrap_or_else(|| err(RouteFailureKind::AccessRevoked, "Pending cancelled."))
    }

    pub(super) fn remove_pending_with_tombstone(&mut self, pending_id: &str, now_mono: Instant) {
        if let Some(entry) = self.pending.remove(pending_id) {
            entry.cancel.cancel();
            entry.notify.notify_waiters();
            self.bump_activity_generation();
        }
        self.cancelled_pending.insert(
            pending_id.to_owned(),
            now_mono + self.config.max_session_lifetime,
        );
        if !self.has_active_work() {
            self.next_periodic_sync_at = None;
            self.staged_snapshot = None;
        }
    }

    pub(super) fn active_lease(
        &self,
        now_mono: Instant,
    ) -> Result<&ActiveLease, RemoteSessionError> {
        if self.requires_fresh_authority {
            return Err(err(
                RouteFailureKind::LeaseUnavailableOrExpired,
                "Host lease was lost or rotated; fresh incarnation authority required.",
            ));
        }
        self.lease
            .as_ref()
            .filter(|l| l.lease_deadline > now_mono)
            .ok_or_else(|| {
                err(
                    RouteFailureKind::LeaseUnavailableOrExpired,
                    "Host lease is unavailable or expired.",
                )
            })
    }

    pub(super) fn is_binding_retired(
        &self,
        route_id: &str,
        kind: RouteKind,
        binding_revision: u64,
    ) -> bool {
        self.retired_bindings
            .get(&(route_id.to_owned(), kind))
            .is_some_and(|retired| *retired >= binding_revision)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn is_decision_locally_invalidated(
        &self,
        decision_id: &str,
        account_id: &str,
        device_key_id: &str,
        generation: u64,
        route_id: &str,
        route_kind: RouteKind,
        binding_revision: u64,
    ) -> bool {
        self.revoked_decisions.contains_key(decision_id)
            || self
                .min_valid_generation_by_account
                .get(account_id)
                .is_some_and(|min| generation < *min)
            || self
                .min_valid_generation_by_device
                .get(&(account_id.to_owned(), device_key_id.to_owned()))
                .is_some_and(|min| generation < *min)
            || self.is_binding_retired(route_id, route_kind, binding_revision)
    }

    pub(super) fn bump_activity_generation(&mut self) {
        self.activity_generation = self.activity_generation.saturating_add(1);
    }
}

pub(super) fn err(kind: RouteFailureKind, msg: &'static str) -> RemoteSessionError {
    RemoteSessionError::new(kind, msg)
}

pub(super) fn conservative_wall_deadline(
    now_mono: Instant,
    now_unix: i64,
    expires_at_unix: i64,
    clock_uncertainty: Duration,
) -> Result<Instant, RemoteSessionError> {
    let remaining = expires_at_unix.saturating_sub(now_unix);
    if remaining <= 0 {
        return Err(err(
            RouteFailureKind::FreshnessExpired,
            "Absolute expiry timestamp is not in the future.",
        ));
    }
    let safe = Duration::from_secs(remaining as u64).saturating_sub(clock_uncertainty);
    if safe.is_zero() {
        return Err(err(
            RouteFailureKind::FreshnessExpired,
            "Remaining validity window does not exceed clock uncertainty.",
        ));
    }
    Ok(now_mono + safe)
}

fn build_active_lease(
    update: ConnectionLeaseUpdate,
    now_mono: Instant,
    now_unix: i64,
    clock_uncertainty: Duration,
) -> Option<ActiveLease> {
    if update.auth.node_id.trim().is_empty()
        || update.auth.token.trim().is_empty()
        || update.owner_user_id.trim().is_empty()
    {
        return None;
    }
    let lease_deadline = conservative_wall_deadline(
        now_mono,
        now_unix,
        update.lease_expires_at,
        clock_uncertainty,
    )
    .ok()?;
    Some(ActiveLease {
        auth: update.auth,
        owner_user_id: update.owner_user_id,
        lease_expires_at: update.lease_expires_at,
        lease_deadline,
    })
}

fn same_lease_identity(a: &ActiveLease, b: &ActiveLease) -> bool {
    a.auth.node_id == b.auth.node_id
        && constant_time_eq(a.auth.token.as_bytes(), b.auth.token.as_bytes())
        && a.owner_user_id == b.owner_user_id
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .fold(0u8, |acc, (&x, &y)| acc | (x ^ y))
            == 0
}
