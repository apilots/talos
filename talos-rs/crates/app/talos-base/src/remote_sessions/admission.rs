//! Pending admission creation, redemption verification and atomic publication.

use std::sync::Arc;

use talos_types::computer_routes::{
    validate_https_origin, RedeemRouteGrantRequest, RedeemRouteGrantResponse, RouteFailureKind,
    RouteKind, MAX_SYNC_COVERED_DECISIONS,
};
use talos_types::ConnectionAuth;
use tokio::sync::Notify;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::state::{
    conservative_wall_deadline, err, LiveSessionEntry, PendingEntry, RedeemedDecision,
    RegistryState,
};
use super::{
    AdmitRemoteSessionRequest, AdmittedRemoteSession, RemoteSessionError, VerifiedRemotePrincipal,
};

pub(super) struct PendingAdmissionSetup {
    pub pending_id: String,
    pub lease_auth: ConnectionAuth,
    pub redeem_request: RedeemRouteGrantRequest,
    pub cancel: CancellationToken,
    pub notify: Arc<Notify>,
    pub pending_deadline: Instant,
}

impl RegistryState {
    pub(super) fn begin_pending_admission(
        &mut self,
        request: &AdmitRemoteSessionRequest,
        now_mono: Instant,
    ) -> Result<PendingAdmissionSetup, RemoteSessionError> {
        self.evict_expired(now_mono);
        if request.route_kind == RouteKind::Native {
            return Err(err(
                RouteFailureKind::ConflictingRouteMode,
                "Alternate admission applies only to Direct or Tunnel routes.",
            ));
        }
        validate_https_origin(&request.origin, request.route_kind)?;
        if request.grant_token.trim().is_empty()
            || request.route_id.trim().is_empty()
            || request.device_key_id.trim().is_empty()
            || request.target_session_id.trim().is_empty()
            || request.binding_revision == 0
            || request.requested_operations.is_empty()
        {
            return Err(err(
                RouteFailureKind::MalformedDiscovery,
                "Admission request contains empty or invalid binding fields.",
            ));
        }

        if self.requires_wake_reconciliation {
            return Err(err(
                RouteFailureKind::FreshnessExpired,
                "Host requires fresh authorization sync after wake before admitting sessions.",
            ));
        }

        let (lease_auth, lease_deadline) = {
            let lease = self.active_lease(now_mono)?;
            (lease.auth.clone(), lease.lease_deadline)
        };
        if self.is_binding_retired(
            &request.route_id,
            request.route_kind,
            request.binding_revision,
        ) {
            return Err(err(
                RouteFailureKind::AccessRevoked,
                "Target route binding revision has been retired.",
            ));
        }
        if self.pending.len() >= self.config.max_pending_admissions
            || self.live.len() >= self.config.max_live_sessions
            || self.pending.len().saturating_add(self.live.len()) >= MAX_SYNC_COVERED_DECISIONS
        {
            return Err(err(
                RouteFailureKind::AccessDenied,
                "Host remote session capacity limit reached.",
            ));
        }
        if !self.can_track_binding_activity(
            &request.route_id,
            request.route_kind,
            request.binding_revision,
        ) {
            return Err(err(
                RouteFailureKind::AccessDenied,
                "Host distinct route binding activity limit reached.",
            ));
        }

        let pending_id = format!("pend-{}", Uuid::new_v4());
        let pending_deadline = (now_mono + self.config.freshness_window).min(lease_deadline);
        let cancel = CancellationToken::new();
        let notify = Arc::new(Notify::new());

        let redeem_request = RedeemRouteGrantRequest {
            grant_token: request.grant_token.clone(),
            pending_id: pending_id.clone(),
            host_incarnation: self.host_incarnation.clone(),
            authority_epoch: self.authority_epoch.clone(),
            route_id: request.route_id.clone(),
            route_kind: request.route_kind,
            origin: request.origin.clone(),
            binding_revision: request.binding_revision,
            deployment_revision: self.deployment_revision,
            device_key_id: request.device_key_id.clone(),
        };
        redeem_request.validate()?;

        self.pending.insert(
            pending_id.clone(),
            PendingEntry {
                route_id: request.route_id.clone(),
                route_kind: request.route_kind,
                binding_revision: request.binding_revision,
                deployment_revision: self.deployment_revision,
                authority_epoch: self.authority_epoch.clone(),
                host_incarnation: self.host_incarnation.clone(),
                decision: None,
                coverage: None,
                cancel: cancel.clone(),
                cancel_reason: None,
                notify: Arc::clone(&notify),
                pending_deadline,
            },
        );
        self.bump_activity_generation();
        self.needs_immediate_sync = true;

        Ok(PendingAdmissionSetup {
            pending_id,
            lease_auth,
            redeem_request,
            cancel,
            notify,
            pending_deadline,
        })
    }

    pub(super) fn attach_redeemed_decision(
        &mut self,
        pending_id: &str,
        request: &AdmitRemoteSessionRequest,
        response: RedeemRouteGrantResponse,
        now_mono: Instant,
        now_unix: i64,
    ) -> Result<(), RemoteSessionError> {
        self.evict_expired(now_mono);
        if self.cancelled_pending.contains_key(pending_id) {
            return Err(err(
                RouteFailureKind::AccessRevoked,
                "Pending admission was cancelled before redemption completed.",
            ));
        }

        let (lease_deadline_local, owner_user_id) = {
            let lease = self.active_lease(now_mono)?;
            (lease.lease_deadline, lease.owner_user_id.clone())
        };
        response.validate(now_unix)?;
        if response.account_id != owner_user_id || response.actor_id != owner_user_id {
            return Err(err(
                RouteFailureKind::AccessDenied,
                "Redeemed grant identity does not match active Host lease owner.",
            ));
        }

        let entry = self.pending.get(pending_id).ok_or_else(|| {
            err(
                RouteFailureKind::AccessRevoked,
                "Pending admission missing.",
            )
        })?;
        if entry.cancel.is_cancelled() {
            return Err(entry
                .cancel_reason
                .clone()
                .unwrap_or_else(|| err(RouteFailureKind::AccessRevoked, "Pending cancelled.")));
        }
        if response.binding.computer_id != self.computer_id
            || response.binding.host_incarnation != self.host_incarnation
            || response.binding.authority_epoch != self.authority_epoch
            || response.binding.deployment_revision != self.deployment_revision
            || entry.authority_epoch != self.authority_epoch
            || entry.host_incarnation != self.host_incarnation
            || entry.deployment_revision != self.deployment_revision
        {
            return Err(err(
                RouteFailureKind::StaleAuthorityEpoch,
                "Redemption response does not match current Host authority binding.",
            ));
        }
        if response.binding.binding_revision != request.binding_revision
            || response.route_id != request.route_id
            || response.route_kind != request.route_kind
            || response.origin != request.origin
            || response.device_key_id != request.device_key_id
            || response.target_session_id != request.target_session_id
        {
            return Err(err(
                RouteFailureKind::OriginOrPeerMismatch,
                "Redemption response binding does not match admission request.",
            ));
        }
        if !request
            .requested_operations
            .iter()
            .all(|op| response.allowed_operations.contains(op))
        {
            return Err(err(
                RouteFailureKind::OperationNotAllowed,
                "Redemption decision does not authorize all requested operations.",
            ));
        }
        if self.is_decision_locally_invalidated(
            &response.decision_id,
            &response.account_id,
            &response.device_key_id,
            response.authorization_generation,
            &response.route_id,
            response.route_kind,
            response.binding.binding_revision,
        ) {
            return Err(err(
                RouteFailureKind::AccessRevoked,
                "Redemption decision was already invalidated locally.",
            ));
        }

        let u = self.config.clock_uncertainty;
        let proof_deadline =
            conservative_wall_deadline(now_mono, now_unix, response.proof_expires_at, u)?;
        let resp_lease =
            conservative_wall_deadline(now_mono, now_unix, response.lease_expires_at, u)?;
        let raw_session =
            conservative_wall_deadline(now_mono, now_unix, response.session_expires_at, u)?;
        let hard_session_cap = now_mono + self.config.max_session_lifetime;
        let lease_deadline = lease_deadline_local.min(resp_lease);
        let session_deadline = raw_session.min(hard_session_cap);
        let effective = session_deadline.min(proof_deadline).min(lease_deadline);
        if effective <= now_mono {
            return Err(err(
                RouteFailureKind::FreshnessExpired,
                "No safe remaining session interval after clock adjustment.",
            ));
        }

        let entry = self
            .pending
            .get_mut(pending_id)
            .expect("pending checked above");
        let access_scope = if response
            .allowed_operations
            .contains(&talos_types::RouteOperation::ComputerRequest)
        {
            let scope = response
                .access_scope
                .as_deref()
                .and_then(|value| talos_app_protocol::relay::parse_sha256_hex(value).ok())
                .ok_or_else(|| {
                    err(
                        RouteFailureKind::AccessDenied,
                        "Missing or invalid access scope.",
                    )
                })?;
            Some(scope)
        } else {
            None
        };
        entry.decision = Some(RedeemedDecision {
            access_scope,
            decision_id: response.decision_id,
            issuer: response.issuer,
            account_id: response.account_id,
            actor_id: response.actor_id,
            actor_profile: response.actor_profile.unwrap_or_default(),
            device_key_id: response.device_key_id,
            target_session_id: response.target_session_id,
            allowed_operations: response.allowed_operations,
            binding: response.binding,
            route_kind: response.route_kind,
            route_id: response.route_id,
            origin: response.origin,
            authorization_generation: response.authorization_generation,
            decision_sequence: response.decision_sequence,
            hard_session_cap,
            session_deadline,
            proof_deadline,
            lease_deadline,
            session_expires_at: response.session_expires_at,
        });
        entry.pending_deadline = entry.pending_deadline.min(effective);
        self.needs_immediate_sync = true;
        Ok(())
    }

    pub(super) fn try_publish_pending(
        &mut self,
        pending_id: &str,
        now_mono: Instant,
    ) -> Option<Result<AdmittedRemoteSession, RemoteSessionError>> {
        self.evict_expired(now_mono);
        let entry = self.pending.get(pending_id)?;
        if entry.cancel.is_cancelled() {
            let reason = entry
                .cancel_reason
                .clone()
                .unwrap_or_else(|| err(RouteFailureKind::AccessRevoked, "Pending cancelled."));
            self.remove_pending_with_tombstone(pending_id, now_mono);
            return Some(Err(reason));
        }

        let decision = entry.decision.as_ref()?;
        let coverage = entry.coverage.as_ref()?;
        if self.requires_wake_reconciliation {
            return None;
        }
        let (lease_deadline, owner_user_id) = match self.active_lease(now_mono) {
            Ok(lease) => (lease.lease_deadline, lease.owner_user_id.clone()),
            Err(error) => {
                self.remove_pending_with_tombstone(pending_id, now_mono);
                return Some(Err(error));
            }
        };
        if decision.account_id != owner_user_id || decision.actor_id != owner_user_id {
            self.remove_pending_with_tombstone(pending_id, now_mono);
            return Some(Err(err(
                RouteFailureKind::AccessDenied,
                "Decision identity does not match active Host lease owner.",
            )));
        }
        if decision.binding.authority_epoch != self.authority_epoch
            || decision.binding.host_incarnation != self.host_incarnation
            || decision.binding.deployment_revision != self.deployment_revision
        {
            self.remove_pending_with_tombstone(pending_id, now_mono);
            return Some(Err(err(
                RouteFailureKind::StaleAuthorityEpoch,
                "Authority changed before session publication.",
            )));
        }
        if self.is_decision_locally_invalidated(
            &decision.decision_id,
            &decision.account_id,
            &decision.device_key_id,
            decision.authorization_generation,
            &decision.route_id,
            decision.route_kind,
            decision.binding.binding_revision,
        ) {
            self.remove_pending_with_tombstone(pending_id, now_mono);
            return Some(Err(err(
                RouteFailureKind::AccessRevoked,
                "Decision invalidated before publication.",
            )));
        }
        if coverage.covered_sequence < decision.decision_sequence
            || coverage.current_generation < decision.authorization_generation
        {
            return None;
        }

        let final_proof = decision.proof_deadline.min(coverage.proof_deadline);
        let final_lease = lease_deadline
            .min(decision.lease_deadline)
            .min(coverage.lease_deadline);
        let final_session = decision
            .session_deadline
            .min(coverage.session_deadline)
            .min(decision.hard_session_cap);
        let effective = coverage
            .freshness_deadline
            .min(final_proof)
            .min(final_lease)
            .min(final_session);
        if effective <= now_mono {
            self.remove_pending_with_tombstone(pending_id, now_mono);
            return Some(Err(err(
                RouteFailureKind::FreshnessExpired,
                "Covering sync freshness expired before publication.",
            )));
        }
        if self.live.len() >= self.config.max_live_sessions
            || self.live.len() >= MAX_SYNC_COVERED_DECISIONS
        {
            self.remove_pending_with_tombstone(pending_id, now_mono);
            return Some(Err(err(
                RouteFailureKind::AccessDenied,
                "Host live session capacity limit reached.",
            )));
        }

        let entry = self.pending.remove(pending_id)?;
        let decision = entry.decision?;
        let coverage = entry.coverage?;
        let route_session_id = format!("rsess-{}", Uuid::new_v4());
        let session_token = format!("rtok-{}-{}", Uuid::new_v4(), Uuid::new_v4());
        let expires_at = decision.session_expires_at.min(coverage.session_expires_at);
        let principal = VerifiedRemotePrincipal {
            route_session_id: route_session_id.clone(),
            decision_id: decision.decision_id.clone(),
            issuer: decision.issuer,
            account_id: decision.account_id,
            actor_id: decision.actor_id,
            actor_profile: decision.actor_profile,
            access_scope: decision.access_scope,
            device_key_id: decision.device_key_id,
            target_session_id: decision.target_session_id,
            allowed_operations: decision.allowed_operations.clone(),
            binding: decision.binding,
            route_kind: decision.route_kind,
            route_id: decision.route_id.clone(),
            origin: decision.origin,
            authorization_generation: decision.authorization_generation,
        };

        self.live.insert(
            route_session_id.clone(),
            LiveSessionEntry {
                decision_id: decision.decision_id.clone(),
                session_token: session_token.clone(),
                principal: principal.clone(),
                decision_sequence: decision.decision_sequence,
                hard_session_cap: decision.hard_session_cap,
                session_deadline: final_session,
                proof_deadline: final_proof,
                lease_deadline: final_lease,
                freshness_deadline: coverage.freshness_deadline,
                cancel: entry.cancel.clone(),
                in_flight_ops: 0,
            },
        );
        self.bump_activity_generation();

        Some(Ok(AdmittedRemoteSession {
            route_session_id,
            session_token,
            decision_id: decision.decision_id,
            route_id: decision.route_id,
            route_kind: decision.route_kind,
            allowed_operations: decision.allowed_operations,
            expires_at,
            principal,
            cancel: entry.cancel,
        }))
    }
}
