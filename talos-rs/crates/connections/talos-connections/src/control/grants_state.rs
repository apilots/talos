//! Internal authority state, per-Computer update/decision tracking, and
//! decision evaluation helpers for [`super::grants::GrantAuthority`].

use std::collections::{HashMap, VecDeque};

use talos_types::computer_routes::{
    AuthorizationDecisionRef, ControlUpdatePayload, CoveredDecisionStatus, HostControlUpdate,
    RouteFailureKind as K, RouteGrantClaims, RouteKind, COMPUTER_ROUTES_PROTOCOL_V1,
    MAX_ROUTE_DESCRIPTOR_CACHE_SECS,
};

use super::{
    ensure, err, random_opaque_token, CurrentProofRef, GrantAuthorityError, GrantAuthorityLimits,
    LiveHostLease,
};

pub(super) type AccountKey = (String, String);
pub(super) type DeviceKey = (String, String, String);
pub(super) type CompIncKey = (String, String);
pub(super) type CompKindKey = (String, RouteKind);
pub(super) type RouteBindKey = (String, String, RouteKind);

pub(super) struct DeviceRecord {
    pub(super) changes: tokio::sync::watch::Sender<()>,
    pub(super) approved: bool,
    pub(super) generation: u64,
}

pub(super) struct StoredGrant {
    pub(super) claims: RouteGrantClaims,
    pub(super) proof: CurrentProofRef,
}

pub(super) struct ActiveDecision {
    pub(super) pending_id: String,
    pub(super) claims: RouteGrantClaims,
    pub(super) decision_sequence: u64,
    pub(super) max_session_expires_at: i64,
    pub(super) proof: CurrentProofRef,
}

#[derive(Default)]
pub(super) struct ComputerState {
    pub(super) watermark_sequence: u64,
    pub(super) truncated_through_sequence: u64,
    pub(super) snapshot_revision: u64,
    pub(super) updates: VecDeque<HostControlUpdate>,
    pub(super) decisions: HashMap<String, ActiveDecision>,
    pub(super) revoked_decisions: HashMap<String, (K, i64)>,
    pub(super) revoked_order: VecDeque<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct RetiredBinding {
    pub(super) revision: u64,
    pub(super) deployment_revision: u64,
    pub(super) retain_until: i64,
}

#[derive(Default)]
pub(super) struct AuthorityState {
    pub(super) authority_epoch: String,
    pub(super) deployment_revision: u64,
    pub(super) limits: GrantAuthorityLimits,
    pub(super) account_generations: HashMap<AccountKey, u64>,
    pub(super) devices: HashMap<DeviceKey, DeviceRecord>,
    pub(super) revoked_proofs: HashMap<String, i64>,
    pub(super) retired_revisions: HashMap<RouteBindKey, RetiredBinding>,
    pub(super) retired_watermarks: HashMap<CompKindKey, RetiredBinding>,
    pub(super) pending_grants: HashMap<[u8; 32], StoredGrant>,
    pub(super) computers: HashMap<CompIncKey, ComputerState>,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_decision(
    s: &AuthorityState,
    comp_key: &CompIncKey,
    lease: &LiveHostLease,
    dec_ref: &AuthorizationDecisionRef,
    decision_id: &str,
    watermark: u64,
    now: i64,
    to_revoke: &mut Vec<(String, K)>,
) -> CoveredDecisionStatus {
    let Some(comp) = s.computers.get(comp_key) else {
        return CoveredDecisionStatus::Unknown;
    };
    let Some(dec) = comp.decisions.get(decision_id) else {
        return comp
            .revoked_decisions
            .get(decision_id)
            .map_or(CoveredDecisionStatus::Unknown, |(r, _)| {
                CoveredDecisionStatus::Denied { reason: *r }
            });
    };
    let c = &dec.claims;
    if c.route_id != dec_ref.route_id
        || c.route_kind != dec_ref.route_kind
        || c.binding.binding_revision != dec_ref.binding_revision
        || dec_ref
            .pending_id
            .as_deref()
            .is_some_and(|pid| pid != dec.pending_id)
    {
        return CoveredDecisionStatus::Denied {
            reason: K::OriginOrPeerMismatch,
        };
    }
    let mut revoke = |reason: K| {
        to_revoke.push((decision_id.to_owned(), reason));
        CoveredDecisionStatus::Denied { reason }
    };
    if c.account_id != lease.owner_user_id
        || s.is_binding_retired(
            &comp_key.0,
            &c.route_id,
            c.route_kind,
            c.binding.binding_revision,
        )
    {
        return revoke(K::AccessRevoked);
    }
    if c.binding.deployment_revision != s.deployment_revision {
        return revoke(K::StaleAuthorityEpoch);
    }
    let (current_gen, proof_exp) = match s.verify_principal_and_proof(
        &c.issuer,
        &c.account_id,
        &c.device_key_id,
        &dec.proof,
        Some(c.authorization_generation),
        now,
    ) {
        Ok(pair) => pair,
        Err(e) => {
            return if e.kind == K::FreshnessExpired {
                CoveredDecisionStatus::Denied { reason: e.kind }
            } else {
                revoke(e.kind)
            }
        }
    };
    if dec_ref
        .required_generation
        .is_some_and(|r| r != current_gen)
        || dec_ref
            .required_sequence
            .is_some_and(|r| r > watermark || r < dec.decision_sequence)
    {
        return CoveredDecisionStatus::Denied {
            reason: K::StaleAuthorityEpoch,
        };
    }
    let session_exp = dec
        .max_session_expires_at
        .min(now.saturating_add(s.limits.session_ttl_secs))
        .min(proof_exp)
        .min(lease.lease_expires_at);
    if session_exp <= now {
        return revoke(K::FreshnessExpired);
    }
    CoveredDecisionStatus::Valid {
        current_generation: current_gen,
        proof_expires_at: proof_exp,
        lease_expires_at: lease.lease_expires_at,
        session_expires_at: session_exp,
    }
}

impl AuthorityState {
    pub(super) fn prune_expired(&mut self, now: i64) {
        self.pending_grants.retain(|_, g| g.claims.expires_at > now);
        self.revoked_proofs.retain(|_, until| *until > now);
        let current_dep = self.deployment_revision;
        self.retired_revisions.retain(|_, entry| {
            entry.deployment_revision >= current_dep || entry.retain_until > now
        });
        self.retired_watermarks.retain(|_, entry| {
            entry.deployment_revision >= current_dep || entry.retain_until > now
        });
        for comp in self.computers.values_mut() {
            comp.decisions.retain(|_, d| d.max_session_expires_at > now);
            comp.revoked_decisions.retain(|_, (_, until)| *until > now);
            comp.revoked_order
                .retain(|id| comp.revoked_decisions.contains_key(id));
        }
    }

    pub(super) fn retired_retain_until(
        &self,
        computer_id: &str,
        route_id: Option<&str>,
        kind: RouteKind,
        rev: u64,
        now: i64,
    ) -> i64 {
        let retention_secs = self
            .limits
            .grant_ttl_secs
            .max(self.limits.session_ttl_secs)
            .max(MAX_ROUTE_DESCRIPTOR_CACHE_SECS);
        let mut retain_until = now.saturating_add(retention_secs);
        for grant in self.pending_grants.values() {
            let c = &grant.claims;
            if c.binding.computer_id == computer_id
                && route_id.is_none_or(|rid| c.route_id == rid)
                && c.route_kind == kind
                && c.binding.binding_revision <= rev
            {
                retain_until = retain_until.max(c.expires_at);
            }
        }
        for ((cid, _), comp) in &self.computers {
            if cid == computer_id {
                for dec in comp.decisions.values() {
                    let c = &dec.claims;
                    if route_id.is_none_or(|rid| c.route_id == rid)
                        && c.route_kind == kind
                        && c.binding.binding_revision <= rev
                    {
                        retain_until = retain_until.max(dec.max_session_expires_at);
                    }
                }
            }
        }
        retain_until
    }

    pub(super) fn supersede_deployment_revision(&mut self) {
        if let Some(next) = self.deployment_revision.checked_add(1) {
            self.deployment_revision = next;
        } else {
            self.authority_epoch = format!("epoch-{}", random_opaque_token(16));
            self.deployment_revision = 1;
        }
        for device in self.devices.values() {
            device.changes.send_replace(());
        }
        self.pending_grants.clear();
        let limits = self.limits;
        for comp in self.computers.values_mut() {
            comp.revoke_decisions_where(K::StaleAuthorityEpoch, limits, |_| true);
        }
        self.retired_revisions.clear();
        self.retired_watermarks.clear();
    }

    pub(super) fn retired_entry_count(&self) -> usize {
        self.retired_revisions.len() + self.retired_watermarks.len()
    }

    fn per_computer_retired_limit(&self) -> usize {
        let limit = self.limits.max_retired_revisions.max(1);
        (limit / 8).clamp(1, 16)
    }

    fn revoke_under_watermark(&mut self, computer_id: &str, kind: RouteKind, max_rev: u64) {
        self.pending_grants.retain(|_, g| {
            !(g.claims.binding.computer_id == computer_id
                && g.claims.route_kind == kind
                && g.claims.binding.binding_revision <= max_rev)
        });
        let (epoch, limits) = (self.authority_epoch.clone(), self.limits);
        for (comp_key, comp) in &mut self.computers {
            if comp_key.0 == computer_id {
                let revoked = comp.revoke_decisions_where(K::AccessRevoked, limits, |d| {
                    d.claims.route_kind == kind && d.claims.binding.binding_revision <= max_rev
                });
                for decision_id in revoked {
                    comp.push_update(
                        comp_key,
                        &epoch,
                        ControlUpdatePayload::RevokeDecision { decision_id },
                        limits,
                    );
                }
            }
        }
    }

    // Keep current-deployment tombstones beyond individual grant lifetimes.
    // At the per-Computer cap, fail closed for this route kind through the
    // highest retired revision, without invalidating unrelated Computers.
    fn fold_computer_retired_into_watermark(
        &mut self,
        comp_kind: &CompKindKey,
        rev: u64,
        retain_until: i64,
        now: i64,
    ) {
        let mut max_rev = rev;
        let mut max_retain = retain_until;
        self.retired_revisions.retain(|(cid, _, kind), entry| {
            if cid == &comp_kind.0 && *kind == comp_kind.1 {
                max_rev = max_rev.max(entry.revision);
                max_retain = max_retain.max(entry.retain_until);
                false
            } else {
                true
            }
        });
        let floor_retain = self.retired_retain_until(&comp_kind.0, None, comp_kind.1, max_rev, now);
        max_retain = max_retain.max(floor_retain);
        self.retired_watermarks.insert(
            comp_kind.clone(),
            RetiredBinding {
                revision: max_rev,
                deployment_revision: self.deployment_revision,
                retain_until: max_retain,
            },
        );
        self.revoke_under_watermark(&comp_kind.0, comp_kind.1, max_rev);
    }

    pub(super) fn record_retired_binding(
        &mut self,
        key: RouteBindKey,
        rev: u64,
        retain_until: i64,
        now: i64,
    ) {
        let comp_kind = (key.0.clone(), key.2);
        if let Some(existing) = self.retired_watermarks.get(&comp_kind).copied() {
            let next_rev = existing.revision.max(rev);
            let raised = next_rev > existing.revision;
            let floor_retain = if raised {
                self.retired_retain_until(&comp_kind.0, None, comp_kind.1, next_rev, now)
            } else {
                retain_until
            };
            let next_retain = existing.retain_until.max(retain_until).max(floor_retain);
            self.retired_watermarks.insert(
                comp_kind.clone(),
                RetiredBinding {
                    revision: next_rev,
                    deployment_revision: self.deployment_revision,
                    retain_until: next_retain,
                },
            );
            if raised {
                self.revoke_under_watermark(&comp_kind.0, comp_kind.1, next_rev);
            }
            return;
        }
        if let Some(entry) = self.retired_revisions.get_mut(&key) {
            entry.revision = entry.revision.max(rev);
            entry.deployment_revision = self.deployment_revision;
            entry.retain_until = entry.retain_until.max(retain_until);
            return;
        }
        let current_dep = self.deployment_revision;
        let per_computer_limit = self.per_computer_retired_limit();
        let comp_count = self
            .retired_revisions
            .iter()
            .filter(|((cid, _, kind), entry)| {
                cid == &comp_kind.0
                    && *kind == comp_kind.1
                    && entry.deployment_revision >= current_dep
            })
            .count();
        if comp_count >= per_computer_limit {
            self.fold_computer_retired_into_watermark(&comp_kind, rev, retain_until, now);
            return;
        }
        let limit = self.limits.max_retired_revisions.max(1);
        if self.retired_entry_count() >= limit {
            self.retired_revisions
                .retain(|_, entry| entry.deployment_revision >= current_dep);
            self.retired_watermarks
                .retain(|_, entry| entry.deployment_revision >= current_dep);
        }
        if self.retired_entry_count() >= limit {
            self.supersede_deployment_revision();
        }
        self.retired_revisions.insert(
            key,
            RetiredBinding {
                revision: rev,
                deployment_revision: self.deployment_revision,
                retain_until,
            },
        );
    }

    pub(super) fn invalidate_generation_scope(
        &mut self,
        issuer: &str,
        account_id: &str,
        dev_id: Option<&str>,
        min_gen: u64,
    ) {
        self.pending_grants.retain(|_, g| {
            !(g.claims.issuer == issuer
                && g.claims.account_id == account_id
                && dev_id.is_none_or(|d| g.claims.device_key_id == d))
        });
        let (epoch, limits) = (self.authority_epoch.clone(), self.limits);
        for (key, comp) in &mut self.computers {
            let revoked = comp.revoke_decisions_where(K::AccessRevoked, limits, |d| {
                d.claims.issuer == issuer
                    && d.claims.account_id == account_id
                    && dev_id.is_none_or(|dev| d.claims.device_key_id == dev)
            });
            if !revoked.is_empty() {
                let payload = ControlUpdatePayload::InvalidateAuthorizationGeneration {
                    account_id: account_id.into(),
                    device_key_id: dev_id.map(str::to_owned),
                    min_valid_generation: min_gen,
                };
                comp.push_update(key, &epoch, payload, limits);
            }
        }
    }

    pub(super) fn verify_principal_and_proof(
        &self,
        issuer: &str,
        account_id: &str,
        dev_id: &str,
        proof: &CurrentProofRef,
        req_gen: Option<u64>,
        now: i64,
    ) -> Result<(u64, i64), GrantAuthorityError> {
        let dev = self
            .devices
            .get(&dev_key(issuer, account_id, dev_id))
            .ok_or_else(|| err(K::AccessDenied, "Device key is not approved."))?;
        ensure(
            dev.approved,
            K::AccessRevoked,
            "Device key has been revoked.",
        )?;
        let acc_gen = self
            .account_generations
            .get(&(issuer.into(), account_id.into()))
            .copied()
            .unwrap_or(1);
        let current_gen = dev.generation.max(acc_gen);
        ensure(
            req_gen.is_none_or(|g| g == current_gen),
            K::AccessRevoked,
            "Authorization generation superseded.",
        )?;
        ensure(
            self.revoked_proofs
                .get(proof.fingerprint())
                .is_none_or(|u| *u <= now),
            K::AccessRevoked,
            "Authentication proof has been revoked.",
        )?;
        let proof_exp = proof
            .verify_current(now, account_id)
            .map_err(|k| err(k, "Authentication proof is not valid."))?;
        Ok((current_gen, proof_exp))
    }

    pub(super) fn check_grant_capacity(
        &self,
        issuer: &str,
        account_id: &str,
        computer_id: &str,
    ) -> Result<(), GrantAuthorityError> {
        let over = self.pending_grants.len() >= self.limits.max_pending_grants
            || self
                .pending_grants
                .values()
                .filter(|g| g.claims.issuer == issuer && g.claims.account_id == account_id)
                .count()
                >= self.limits.max_pending_grants_per_account
            || self
                .pending_grants
                .values()
                .filter(|g| g.claims.binding.computer_id == computer_id)
                .count()
                >= self.limits.max_pending_grants_per_computer;
        ensure(
            !over,
            K::FreshnessExpired,
            "Pending grant capacity is exhausted.",
        )
    }

    pub(super) fn check_decision_capacity(
        &self,
        comp_key: &CompIncKey,
    ) -> Result<(), GrantAuthorityError> {
        let total: usize = self.computers.values().map(|c| c.decisions.len()).sum();
        let over = total >= self.limits.max_active_decisions
            || self.computers.get(comp_key).is_some_and(|c| {
                c.decisions.len() >= self.limits.max_active_decisions_per_computer
            });
        ensure(
            !over,
            K::FreshnessExpired,
            "Active decision capacity is exhausted.",
        )
    }

    pub(super) fn is_binding_retired(
        &self,
        computer_id: &str,
        route_id: &str,
        kind: RouteKind,
        rev: u64,
    ) -> bool {
        self.retired_watermarks
            .get(&(computer_id.into(), kind))
            .is_some_and(|entry| rev <= entry.revision)
            || self
                .retired_revisions
                .get(&(computer_id.into(), route_id.into(), kind))
                .is_some_and(|entry| rev <= entry.revision)
    }
}

impl ComputerState {
    pub(super) fn revoke_decisions_where(
        &mut self,
        reason: K,
        limits: GrantAuthorityLimits,
        pred: impl Fn(&ActiveDecision) -> bool,
    ) -> Vec<String> {
        let ids: Vec<String> = self
            .decisions
            .iter()
            .filter(|(_, d)| pred(d))
            .map(|(id, _)| id.clone())
            .collect();
        for id in &ids {
            self.revoke_decision_entry(id, reason, limits);
        }
        ids
    }

    pub(super) fn revoke_decision_entry(
        &mut self,
        decision_id: &str,
        reason: K,
        limits: GrantAuthorityLimits,
    ) {
        if let Some(removed) = self.decisions.remove(decision_id) {
            if limits.max_revoked_decisions_per_computer == 0 {
                return;
            }
            if !self.revoked_decisions.contains_key(decision_id) {
                while self.revoked_order.len() >= limits.max_revoked_decisions_per_computer {
                    if let Some(evicted) = self.revoked_order.pop_front() {
                        self.revoked_decisions.remove(&evicted);
                    }
                }
                self.revoked_order.push_back(decision_id.to_owned());
            }
            self.revoked_decisions.insert(
                decision_id.to_owned(),
                (reason, removed.max_session_expires_at),
            );
        }
    }

    pub(super) fn push_update(
        &mut self,
        key: &CompIncKey,
        epoch: &str,
        payload: ControlUpdatePayload,
        limits: GrantAuthorityLimits,
    ) {
        self.watermark_sequence = self.watermark_sequence.saturating_add(1);
        let sequence = self.watermark_sequence;
        if limits.max_updates_per_computer == 0 {
            self.truncated_through_sequence = sequence;
            self.snapshot_revision = self.snapshot_revision.saturating_add(1);
            return;
        }
        while self.updates.len() >= limits.max_updates_per_computer {
            if let Some(dropped) = self.updates.pop_front() {
                self.truncated_through_sequence =
                    self.truncated_through_sequence.max(dropped.sequence);
                self.snapshot_revision = self.snapshot_revision.saturating_add(1);
            }
        }
        self.updates.push_back(HostControlUpdate {
            protocol_version: COMPUTER_ROUTES_PROTOCOL_V1,
            update_id: format!("upd-{}", random_opaque_token(12)),
            computer_id: key.0.clone(),
            host_incarnation: key.1.clone(),
            authority_epoch: epoch.to_owned(),
            sequence,
            payload,
        });
    }
}

pub(super) fn dev_key(issuer: &str, account_id: &str, device_key_id: &str) -> DeviceKey {
    (
        issuer.to_owned(),
        account_id.to_owned(),
        device_key_id.to_owned(),
    )
}
