//! Single-mutex alternate-route grant issuance, atomic redemption, revocation
//! and bounded authorization reconciliation for feat-075 Computer routes.

use std::sync::{Arc, Mutex, MutexGuard};

use talos_types::computer_routes::{
    AuthorizationSyncMode, AuthorizationSyncResponse, ControlUpdatePayload, CoveredDecisionOutcome,
    CoveredDecisionStatus, IssueRouteGrantResponse, RedeemRouteGrantResponse,
    RouteFailureKind as K, RouteKind,
};

use super::grants_state::{
    dev_key, evaluate_decision, ActiveDecision, AuthorityState, DeviceRecord, StoredGrant,
};
use super::{build_redeem_response, ensure, err, random_opaque_token, sha256_bytes, valid_now};
pub use super::{
    AuthorityClock, CurrentProofRef, GrantAuthorityError, GrantAuthorityLimits, IssueGrantInput,
    LiveHostLease, RedeemGrantInput, ResolvedRouteBinding, SyncAuthorizationInput,
};

#[derive(Clone)]
pub struct GrantAuthority {
    state: Arc<Mutex<AuthorityState>>,
    clock: AuthorityClock,
}

impl GrantAuthority {
    pub fn new(deployment_revision: u64, limits: GrantAuthorityLimits) -> Self {
        Self::with_clock(
            deployment_revision,
            limits,
            Arc::new(|| chrono::Utc::now().timestamp()),
        )
    }

    pub fn with_clock(
        deployment_revision: u64,
        limits: GrantAuthorityLimits,
        clock: AuthorityClock,
    ) -> Self {
        let state = AuthorityState {
            authority_epoch: format!("epoch-{}", random_opaque_token(16)),
            deployment_revision: deployment_revision.max(1),
            limits: limits.normalized(),
            ..AuthorityState::default()
        };
        Self {
            state: Arc::new(Mutex::new(state)),
            clock,
        }
    }

    pub fn authority_epoch(&self) -> String {
        self.lock_state().authority_epoch.clone()
    }

    pub fn deployment_revision(&self) -> u64 {
        self.lock_state().deployment_revision
    }

    pub(crate) fn demand_current(
        &self,
        issuer: &str,
        owner: &str,
        device: &str,
        scope: &crate::control::DemandAuthorization,
    ) -> bool {
        let now = (self.clock)();
        let s = self.lock_state();
        let Some(record) = s.devices.get(&dev_key(issuer, owner, device)) else {
            return false;
        };
        let account = s
            .account_generations
            .get(&(issuer.into(), owner.into()))
            .copied()
            .unwrap_or(1);
        record.approved
            && scope.is_current(
                record.generation.max(account),
                s.deployment_revision,
                &s.authority_epoch,
                s.revoked_proofs
                    .get(scope.fingerprint())
                    .is_some_and(|until| *until > now),
            )
    }

    pub(crate) fn retains_tunnel(&self, node: &str, revision: u64) -> bool {
        let s = self.lock_and_prune();
        let matches = |c: &talos_types::computer_routes::RouteGrantClaims| {
            c.route_kind == RouteKind::Tunnel
                && c.binding.computer_id == node
                && c.binding.binding_revision == revision
        };
        s.pending_grants.values().any(|g| matches(&g.claims))
            || s.computers
                .iter()
                .any(|((id, _), c)| id == node && c.decisions.values().any(|d| matches(&d.claims)))
    }

    pub fn pending_grant_count(&self) -> usize {
        let s = self.lock_and_prune();
        s.pending_grants.len()
    }

    pub fn active_decision_count(&self) -> usize {
        let s = self.lock_and_prune();
        s.computers.values().map(|c| c.decisions.len()).sum()
    }

    pub fn retired_revision_count(&self) -> usize {
        let s = self.lock_and_prune();
        s.retired_entry_count()
    }

    pub(super) fn device_changes(
        &self,
        issuer: &str,
        account: &str,
        device: &str,
    ) -> Option<tokio::sync::watch::Receiver<()>> {
        self.lock_state()
            .devices
            .get(&dev_key(issuer, account, device))
            .map(|r| r.changes.subscribe())
    }

    pub fn verify_device_approved(
        &self,
        issuer: &str,
        account_id: &str,
        device_key_id: &str,
    ) -> Result<u64, GrantAuthorityError> {
        let ok = ![issuer, account_id, device_key_id]
            .iter()
            .any(|v| v.trim().is_empty());
        ensure(ok, K::AccessDenied, "Device key is required.")?;
        let s = self.lock_state();
        let dev = s
            .devices
            .get(&dev_key(issuer, account_id, device_key_id))
            .ok_or_else(|| err(K::AccessDenied, "Device key is not approved."))?;
        ensure(
            dev.approved,
            K::AccessRevoked,
            "Device key has been revoked.",
        )?;
        let acc_gen = s
            .account_generations
            .get(&(issuer.into(), account_id.into()))
            .copied()
            .unwrap_or(1);
        Ok(dev.generation.max(acc_gen))
    }

    pub fn is_proof_revoked(&self, proof_fingerprint: &str) -> bool {
        if proof_fingerprint.trim().is_empty() {
            return false;
        }
        let now = (self.clock)();
        let mut s = self.lock_state();
        s.prune_expired(now);
        s.revoked_proofs
            .get(proof_fingerprint)
            .is_some_and(|until| *until > now)
    }

    pub fn approve_device(
        &self,
        issuer: &str,
        account_id: &str,
        device_key_id: &str,
    ) -> Result<u64, GrantAuthorityError> {
        let ok = ![issuer, account_id, device_key_id]
            .iter()
            .any(|v| v.trim().is_empty());
        ensure(
            ok,
            K::MalformedDiscovery,
            "Device enrollment scope must not be empty.",
        )?;
        let mut s = self.lock_state();
        let acc_gen = *s
            .account_generations
            .entry((issuer.into(), account_id.into()))
            .or_insert(1);
        let key = dev_key(issuer, account_id, device_key_id);
        if device_key_id.starts_with(crate::http_routes::devices::AUTO_PREFIX) {
            if let Some(device) = s.devices.get(&key) {
                ensure(
                    device.approved,
                    K::AccessRevoked,
                    "Device key has been revoked.",
                )?;
                return Ok(device.generation.max(acc_gen));
            }
        }
        let next = s
            .devices
            .get(&key)
            .map_or(acc_gen, |r| r.generation.max(acc_gen).saturating_add(1));
        s.devices.insert(
            key,
            DeviceRecord {
                changes: tokio::sync::watch::channel(()).0,
                approved: true,
                generation: next,
            },
        );
        Ok(next)
    }

    pub fn revoke_device(&self, issuer: &str, account_id: &str, device_key_id: &str) -> u64 {
        let mut s = self.lock_and_prune();
        let acc_gen = s
            .account_generations
            .get(&(issuer.into(), account_id.into()))
            .copied()
            .unwrap_or(1);
        let key = dev_key(issuer, account_id, device_key_id);
        let next = s
            .devices
            .get(&key)
            .map_or(acc_gen, |r| r.generation.max(acc_gen))
            .saturating_add(1);
        s.devices.insert(
            key,
            DeviceRecord {
                changes: tokio::sync::watch::channel(()).0,
                approved: false,
                generation: next,
            },
        );
        s.invalidate_generation_scope(issuer, account_id, Some(device_key_id), next);
        next
    }

    pub fn revoke_account(&self, issuer: &str, account_id: &str) -> u64 {
        let mut s = self.lock_and_prune();
        let max_dev = s
            .devices
            .iter()
            .filter(|((i, a, _), _)| i == issuer && a == account_id)
            .map(|(_, r)| r.generation)
            .max()
            .unwrap_or(1);
        let key = (issuer.into(), account_id.into());
        let next = s
            .account_generations
            .get(&key)
            .copied()
            .unwrap_or(1)
            .max(max_dev)
            .saturating_add(1);
        s.account_generations.insert(key, next);
        for ((i, a, _), device) in &s.devices {
            if i == issuer && a == account_id {
                device.changes.send_replace(());
            }
        }
        s.invalidate_generation_scope(issuer, account_id, None, next);
        next
    }

    pub fn revoke_proof(&self, issuer: &str, account_id: &str, proof_fp: &str, until_secs: i64) {
        if proof_fp.trim().is_empty() {
            return;
        }
        let now = (self.clock)();
        let mut s = self.lock_state();
        s.prune_expired(now);
        let until = until_secs.max(now.saturating_add(1));
        if s.revoked_proofs.len() >= s.limits.max_revoked_proofs
            && !s.revoked_proofs.contains_key(proof_fp)
        {
            if let Some(old) = s
                .revoked_proofs
                .iter()
                .min_by_key(|(_, e)| *e)
                .map(|(k, _)| k.clone())
            {
                s.revoked_proofs.remove(&old);
            }
        }
        for ((i, a, _), device) in &s.devices {
            if i == issuer && a == account_id {
                device.changes.send_replace(());
            }
        }
        s.revoked_proofs
            .entry(proof_fp.into())
            .and_modify(|e| *e = (*e).max(until))
            .or_insert(until);
        s.pending_grants.retain(|_, g| {
            !(g.claims.issuer == issuer
                && g.claims.account_id == account_id
                && g.proof.fingerprint() == proof_fp)
        });
        let (epoch, limits) = (s.authority_epoch.clone(), s.limits);
        for (key, comp) in &mut s.computers {
            for id in comp.revoke_decisions_where(K::AccessRevoked, limits, |d| {
                d.claims.issuer == issuer
                    && d.claims.account_id == account_id
                    && d.proof.fingerprint() == proof_fp
            }) {
                comp.push_update(
                    key,
                    &epoch,
                    ControlUpdatePayload::RevokeDecision { decision_id: id },
                    limits,
                );
            }
        }
    }

    /// Fence all in-flight grants and active decisions for a transiently disconnected
    /// alternate route binding without permanently tombstoning the recoverable revision.
    pub fn fence_binding_disconnect(
        &self,
        computer_id: &str,
        inc: &str,
        route_id: &str,
        kind: RouteKind,
        rev: u64,
    ) {
        if kind == RouteKind::Native || rev == 0 {
            return;
        }
        let mut s = self.lock_and_prune();
        s.pending_grants.retain(|_, g| {
            !(g.claims.binding.computer_id == computer_id
                && g.claims.route_id == route_id
                && g.claims.route_kind == kind
                && g.claims.binding.binding_revision <= rev)
        });
        let (epoch, limits) = (s.authority_epoch.clone(), s.limits);
        let key = (computer_id.into(), inc.into());
        if let Some(comp) = s.computers.get_mut(&key) {
            let revoked = comp.revoke_decisions_where(K::AccessRevoked, limits, |d| {
                d.claims.route_id == route_id
                    && d.claims.route_kind == kind
                    && d.claims.binding.binding_revision <= rev
            });
            for decision_id in revoked {
                comp.push_update(
                    &key,
                    &epoch,
                    ControlUpdatePayload::RevokeDecision { decision_id },
                    limits,
                );
            }
        }
    }

    pub fn retire_binding_revision(
        &self,
        computer_id: &str,
        inc: &str,
        route_id: &str,
        kind: RouteKind,
        rev: u64,
    ) {
        if kind == RouteKind::Native || rev == 0 {
            return;
        }
        let now = (self.clock)();
        let mut s = self.lock_state();
        s.prune_expired(now);
        let retain_until = s.retired_retain_until(computer_id, Some(route_id), kind, rev, now);
        s.pending_grants.retain(|_, g| {
            !(g.claims.binding.computer_id == computer_id
                && g.claims.route_id == route_id
                && g.claims.route_kind == kind
                && g.claims.binding.binding_revision <= rev)
        });
        let limits = s.limits;
        for ((cid, _), comp) in &mut s.computers {
            if cid == computer_id {
                comp.revoke_decisions_where(K::AccessRevoked, limits, |d| {
                    d.claims.route_id == route_id
                        && d.claims.route_kind == kind
                        && d.claims.binding.binding_revision <= rev
                });
            }
        }
        s.record_retired_binding(
            (computer_id.into(), route_id.into(), kind),
            rev,
            retain_until,
            now,
        );
        let epoch = s.authority_epoch.clone();
        let key = (computer_id.into(), inc.into());
        if let Some(comp) = s.computers.get_mut(&key) {
            let payload = ControlUpdatePayload::RetireBindingRevision {
                route_id: route_id.into(),
                route_kind: kind,
                retired_revision: rev,
            };
            comp.push_update(&key, &epoch, payload, limits);
        }
    }

    pub fn invalidate_computer_incarnation(
        &self,
        computer_id: &str,
        host_incarnation: Option<&str>,
    ) {
        let mut s = self.lock_state();
        s.pending_grants.retain(|_, g| {
            !(g.claims.binding.computer_id == computer_id
                && host_incarnation.is_none_or(|i| g.claims.binding.host_incarnation == i))
        });
        s.computers.retain(|(cid, inc), _| {
            !(cid == computer_id && host_incarnation.is_none_or(|t| inc == t))
        });
    }

    pub fn revoke_decision(&self, computer_id: &str, inc: &str, decision_id: &str) {
        let mut s = self.lock_state();
        let (epoch, limits) = (s.authority_epoch.clone(), s.limits);
        let key = (computer_id.into(), inc.into());
        if let Some(comp) = s.computers.get_mut(&key) {
            if comp.decisions.contains_key(decision_id) {
                comp.revoke_decision_entry(decision_id, K::AccessRevoked, limits);
                comp.push_update(
                    &key,
                    &epoch,
                    ControlUpdatePayload::RevokeDecision {
                        decision_id: decision_id.into(),
                    },
                    limits,
                );
            }
        }
    }

    pub fn advance_deployment_revision(
        &self,
        new_revision: u64,
    ) -> Result<(), GrantAuthorityError> {
        let mut s = self.lock_state();
        ensure(
            new_revision > s.deployment_revision,
            K::StaleAuthorityEpoch,
            "Deployment revision must strictly advance.",
        )?;
        s.deployment_revision = new_revision;
        for device in s.devices.values() {
            device.changes.send_replace(());
        }
        s.pending_grants.clear();
        let limits = s.limits;
        for comp in s.computers.values_mut() {
            comp.revoke_decisions_where(K::StaleAuthorityEpoch, limits, |_| true);
        }
        let now = (self.clock)();
        s.prune_expired(now);
        Ok(())
    }

    pub fn issue_grant(
        &self,
        input: IssueGrantInput,
    ) -> Result<IssueRouteGrantResponse, GrantAuthorityError> {
        input.request.validate()?;
        input.validate_principals()?;
        let now = valid_now((self.clock)())?;
        input.host_lease.validate_live(now)?;
        let mut s = self.lock_state();
        s.prune_expired(now);

        let (req, lease) = (&input.request, &input.host_lease);
        let owned =
            lease.computer_id == input.computer_id && lease.owner_user_id == input.account_id;
        ensure(
            owned,
            K::AccessDenied,
            "Host lease does not match Computer or owner.",
        )?;
        ensure(
            req.authority_epoch == s.authority_epoch,
            K::StaleAuthorityEpoch,
            "Grant authority epoch is stale.",
        )?;
        ensure(
            req.deployment_revision == s.deployment_revision,
            K::StaleAuthorityEpoch,
            "Deployment revision is stale.",
        )?;
        input
            .resolved_route
            .verify_for_issue(req, lease, s.deployment_revision, now)?;
        ensure(
            !s.is_binding_retired(
                &input.computer_id,
                &req.route_id,
                req.kind,
                req.binding_revision,
            ),
            K::AccessRevoked,
            "Route binding revision has been retired.",
        )?;

        let (auth_gen, proof_exp) = s.verify_principal_and_proof(
            &input.issuer,
            &input.account_id,
            &req.device_key_id,
            &input.proof,
            None,
            now,
        )?;
        s.check_grant_capacity(&input.issuer, &input.account_id, &input.computer_id)?;
        let expires_at = now
            .saturating_add(s.limits.grant_ttl_secs)
            .min(proof_exp)
            .min(lease.lease_expires_at)
            .min(input.resolved_route.descriptor.expires_at);
        ensure(
            expires_at > now,
            K::FreshnessExpired,
            "No safe grant validity interval remains.",
        )?;

        let grant_token = random_opaque_token(32);
        let grant_id = format!("grant-{}", random_opaque_token(12));
        let (epoch, dep_rev) = (s.authority_epoch.clone(), s.deployment_revision);
        let (claims, proof) = input.into_claims(
            grant_id.clone(),
            epoch.clone(),
            dep_rev,
            auth_gen,
            now,
            expires_at,
        )?;
        let (route_id, route_kind) = (claims.route_id.clone(), claims.route_kind);
        s.pending_grants.insert(
            sha256_bytes(grant_token.as_bytes()),
            StoredGrant { claims, proof },
        );
        Ok(IssueRouteGrantResponse {
            grant_token,
            grant_id,
            authority_epoch: epoch,
            route_id,
            route_kind,
            issued_at: now,
            expires_at,
        })
    }

    pub fn redeem_grant(
        &self,
        input: RedeemGrantInput,
    ) -> Result<RedeemRouteGrantResponse, GrantAuthorityError> {
        input.request.validate()?;
        let now = valid_now((self.clock)())?;
        input.host_lease.validate_live(now)?;
        let token_hash = sha256_bytes(input.request.grant_token.as_bytes());
        let mut s = self.lock_state();
        s.prune_expired(now);

        let (req, lease) = (&input.request, &input.host_lease);
        let fresh_epoch = req.authority_epoch == s.authority_epoch
            && req.deployment_revision == s.deployment_revision;
        ensure(
            fresh_epoch,
            K::StaleAuthorityEpoch,
            "Redemption epoch or deployment revision is stale.",
        )?;
        ensure(
            lease.host_incarnation == req.host_incarnation,
            K::StaleAuthorityEpoch,
            "Host incarnation does not match live lease.",
        )?;

        let Some(grant) = s.pending_grants.get(&token_hash) else {
            return Err(err(
                K::GrantInvalidOrConsumed,
                "Route grant is unknown, expired, or consumed.",
            ));
        };
        let c = &grant.claims;
        if c.expires_at <= now {
            s.pending_grants.remove(&token_hash);
            return Err(err(K::GrantInvalidOrConsumed, "Route grant has expired."));
        }
        ensure(
            input.matches_claims(c),
            K::OriginOrPeerMismatch,
            "Grant does not match live Host lease or route.",
        )?;
        let route = input
            .current_route
            .as_ref()
            .ok_or_else(|| err(K::AccessRevoked, "Target route is no longer published."))?;
        route.verify_for_claims(c, lease, s.deployment_revision, now)?;
        if s.is_binding_retired(
            &c.binding.computer_id,
            &c.route_id,
            c.route_kind,
            c.binding.binding_revision,
        ) {
            s.pending_grants.remove(&token_hash);
            return Err(err(
                K::AccessRevoked,
                "Route binding revision has been retired.",
            ));
        }
        let (current_gen, proof_exp) = match s.verify_principal_and_proof(
            &c.issuer,
            &c.account_id,
            &c.device_key_id,
            &grant.proof,
            Some(c.authorization_generation),
            now,
        ) {
            Ok(pair) => pair,
            Err(error) => {
                if error.kind != K::FreshnessExpired {
                    s.pending_grants.remove(&token_hash);
                }
                return Err(error);
            }
        };

        let max_session_exp = now.saturating_add(s.limits.session_ttl_secs);
        let session_exp = max_session_exp.min(proof_exp).min(lease.lease_expires_at);
        ensure(
            session_exp > now,
            K::FreshnessExpired,
            "No safe session validity interval remains.",
        )?;
        let comp_key = (lease.computer_id.clone(), lease.host_incarnation.clone());
        s.check_decision_capacity(&comp_key)?;

        let grant = s
            .pending_grants
            .remove(&token_hash)
            .expect("verified grant");
        let decision_id = format!("dec-{}", random_opaque_token(12));
        let comp = s.computers.entry(comp_key).or_default();
        comp.watermark_sequence = comp.watermark_sequence.saturating_add(1);
        let seq = comp.watermark_sequence;
        let mut response = build_redeem_response(
            decision_id.clone(),
            &grant.claims,
            current_gen,
            seq,
            proof_exp,
            lease.lease_expires_at,
            session_exp,
            now,
        )?;
        response.actor_profile = Some(grant.proof.profile.clone());
        if response
            .allowed_operations
            .contains(&talos_types::RouteOperation::ComputerRequest)
        {
            let target = super::device_proof::ResourceAuthority {
                epoch: &response.binding.authority_epoch,
                deployment: response.binding.deployment_revision,
                computer: &response.binding.computer_id,
                incarnation: &response.binding.host_incarnation,
            };
            let scope = super::device_proof::access_scope(
                &response.issuer,
                &response.account_id,
                &response.device_key_id,
                current_gen,
                &grant.proof,
                target,
            );
            let digest = sha2::digest::Output::<sha2::Sha256>::from(scope);
            response.access_scope = Some(format!("{digest:x}"));
        }
        comp.decisions.insert(
            decision_id,
            ActiveDecision {
                pending_id: input.request.pending_id,
                claims: grant.claims,
                decision_sequence: seq,
                max_session_expires_at: max_session_exp,
                proof: grant.proof,
            },
        );
        Ok(response)
    }

    pub fn sync_authorization(
        &self,
        input: SyncAuthorizationInput,
    ) -> Result<AuthorizationSyncResponse, GrantAuthorityError> {
        input.request.validate()?;
        let now = valid_now((self.clock)())?;
        input.host_lease.validate_live(now)?;
        let mut s = self.lock_state();
        s.prune_expired(now);

        let (req, lease) = (&input.request, &input.host_lease);
        ensure(
            req.covered_decisions.len() <= s.limits.max_sync_decisions,
            K::MalformedDiscovery,
            "coveredDecisions exceeds bounded limit.",
        )?;
        ensure(
            req.authority_epoch == s.authority_epoch,
            K::StaleAuthorityEpoch,
            "Sync authority epoch is stale.",
        )?;
        ensure(
            lease.host_incarnation == req.host_incarnation,
            K::StaleAuthorityEpoch,
            "Sync host incarnation does not match live lease.",
        )?;

        let comp_key = (lease.computer_id.clone(), lease.host_incarnation.clone());
        let (watermark, truncated, snap_rev, updates) = match s.computers.get(&comp_key) {
            Some(comp) => {
                ensure(
                    req.last_applied_sequence <= comp.watermark_sequence,
                    K::StaleAuthorityEpoch,
                    "lastAppliedSequence exceeds watermark.",
                )?;
                let u = comp
                    .updates
                    .iter()
                    .filter(|u| u.sequence > req.last_applied_sequence)
                    .cloned()
                    .collect();
                (
                    comp.watermark_sequence,
                    comp.truncated_through_sequence,
                    comp.snapshot_revision.max(1),
                    u,
                )
            }
            None if req.last_applied_sequence > 0 => {
                return Err(err(
                    K::StaleAuthorityEpoch,
                    "Unknown incarnation cannot carry non-zero sequence.",
                ))
            }
            None => (0, 0, 1, Vec::new()),
        };

        let (mode, snapshot_id, snapshot_revision, updates) =
            if req.last_applied_sequence < truncated {
                (
                    AuthorizationSyncMode::FullSnapshot,
                    Some(format!("snap-{snap_rev}-{watermark}")),
                    Some(snap_rev),
                    Vec::new(),
                )
            } else {
                (AuthorizationSyncMode::Incremental, None, None, updates)
            };

        let mut decisions = Vec::with_capacity(req.covered_decisions.len());
        let mut to_revoke = Vec::new();
        for dec_ref in &req.covered_decisions {
            let (id, status) = match dec_ref.decision_id.as_deref() {
                None => (
                    dec_ref.pending_id.clone().unwrap_or_default(),
                    CoveredDecisionStatus::Unknown,
                ),
                Some(did) => (
                    did.to_owned(),
                    evaluate_decision(
                        &s,
                        &comp_key,
                        lease,
                        dec_ref,
                        did,
                        watermark,
                        now,
                        &mut to_revoke,
                    ),
                ),
            };
            decisions.push(CoveredDecisionOutcome {
                decision_id: id,
                covered_sequence: watermark,
                status,
            });
        }
        let limits = s.limits;
        if let Some(comp) = s.computers.get_mut(&comp_key) {
            for (id, reason) in to_revoke {
                comp.revoke_decision_entry(&id, reason, limits);
            }
        }

        let response = AuthorizationSyncResponse {
            sync_request_id: req.sync_request_id.clone(),
            authority_epoch: s.authority_epoch.clone(),
            host_incarnation: lease.host_incarnation.clone(),
            mode,
            watermark_sequence: watermark,
            snapshot_id,
            snapshot_revision,
            next_cursor: None,
            updates,
            decisions,
            lease_expires_at: lease.lease_expires_at,
            server_time_at: now,
        };
        response.validate_against(req)?;
        Ok(response)
    }

    fn lock_state(&self) -> MutexGuard<'_, AuthorityState> {
        self.state.lock().expect("grant authority lock")
    }

    fn lock_and_prune(&self) -> MutexGuard<'_, AuthorityState> {
        let now = (self.clock)();
        let mut s = self.lock_state();
        s.prune_expired(now);
        s
    }
}
