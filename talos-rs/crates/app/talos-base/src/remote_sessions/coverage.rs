//! Invalidation application, exact decision coverage, and sync request building.

use std::collections::HashSet;
use std::time::Duration;

use talos_types::computer_routes::{
    AuthorizationDecisionRef, AuthorizationSyncRequest, ControlUpdatePayload,
    CoveredDecisionOutcome, CoveredDecisionStatus, RouteFailureKind,
};
use tokio::time::Instant;
use uuid::Uuid;

use super::reconcile::SentSyncRecord;
use super::state::{err, CoverageProof, RegistryState};
use super::RemoteSessionError;

impl RegistryState {
    pub(super) fn apply_update_payload(
        &mut self,
        payload: &ControlUpdatePayload,
        now_mono: Instant,
    ) {
        match payload {
            ControlUpdatePayload::InvalidateAuthorizationGeneration {
                account_id,
                device_key_id,
                min_valid_generation,
            } => {
                if let Some(device_key) = device_key_id {
                    let e = self
                        .min_valid_generation_by_device
                        .entry((account_id.clone(), device_key.clone()))
                        .or_insert(0);
                    *e = (*e).max(*min_valid_generation);
                } else {
                    let e = self
                        .min_valid_generation_by_account
                        .entry(account_id.clone())
                        .or_insert(0);
                    *e = (*e).max(*min_valid_generation);
                }
                self.cancel_invalidated_entries();
            }
            ControlUpdatePayload::RetireBindingRevision {
                route_id,
                route_kind,
                retired_revision,
            } => {
                let e = self
                    .retired_bindings
                    .entry((route_id.clone(), *route_kind))
                    .or_insert(0);
                *e = (*e).max(*retired_revision);
                self.cancel_invalidated_entries();
            }
            ControlUpdatePayload::RevokeDecision { decision_id } => {
                self.revoke_decision_id(decision_id, RouteFailureKind::AccessRevoked, now_mono);
            }
            ControlUpdatePayload::RequestSync => self.needs_immediate_sync = true,
        }
    }

    pub(super) fn revoke_decision_id(
        &mut self,
        decision_id: &str,
        reason: RouteFailureKind,
        now_mono: Instant,
    ) {
        self.revoked_decisions.insert(
            decision_id.to_owned(),
            now_mono + self.config.max_session_lifetime,
        );
        let failure = err(reason, "Remote session decision was revoked.");
        let mut changed = false;
        for pending in self.pending.values_mut() {
            if pending
                .decision
                .as_ref()
                .is_some_and(|d| d.decision_id == decision_id)
                && !pending.cancel.is_cancelled()
            {
                pending.cancel_reason = Some(failure.clone());
                pending.cancel.cancel();
                pending.notify.notify_waiters();
                changed = true;
            }
        }
        let matching_live: Vec<String> = self
            .live
            .iter()
            .filter(|(_, s)| s.decision_id == decision_id)
            .map(|(id, _)| id.clone())
            .collect();
        for id in matching_live {
            if let Some(session) = self.live.remove(&id) {
                session.cancel.cancel();
                changed = true;
            }
        }
        if changed {
            self.bump_activity_generation();
        }
    }

    fn cancel_invalidated_entries(&mut self) {
        let mut changed = false;
        let failure = err(
            RouteFailureKind::AccessRevoked,
            "Authorization generation or route binding was invalidated.",
        );
        let invalid_pending: Vec<String> = self
            .pending
            .iter()
            .filter(|(_, p)| {
                !p.cancel.is_cancelled()
                    && (self.is_binding_retired(&p.route_id, p.route_kind, p.binding_revision)
                        || p.decision.as_ref().is_some_and(|d| {
                            self.is_decision_locally_invalidated(
                                &d.decision_id,
                                &d.account_id,
                                &d.device_key_id,
                                d.authorization_generation,
                                &d.route_id,
                                d.route_kind,
                                d.binding.binding_revision,
                            )
                        }))
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in invalid_pending {
            if let Some(p) = self.pending.get_mut(&id) {
                p.cancel_reason = Some(failure.clone());
                p.cancel.cancel();
                p.notify.notify_waiters();
                changed = true;
            }
        }
        let invalid_live: Vec<String> = self
            .live
            .iter()
            .filter(|(_, s)| {
                self.is_decision_locally_invalidated(
                    &s.decision_id,
                    &s.principal.account_id,
                    &s.principal.device_key_id,
                    s.principal.authorization_generation,
                    &s.principal.route_id,
                    s.principal.route_kind,
                    s.principal.binding.binding_revision,
                )
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in invalid_live {
            if let Some(session) = self.live.remove(&id) {
                session.cancel.cancel();
                changed = true;
            }
        }
        if changed {
            self.bump_activity_generation();
        }
    }

    pub(super) fn apply_valid_decisions(
        &mut self,
        valid_decisions: &[CoveredDecisionOutcome],
        covered_sent_ids: &HashSet<String>,
        send_time: Instant,
        server_time_at: i64,
        resp_lease_expires_at: i64,
        now_mono: Instant,
    ) {
        // Evict expired leases, pending admissions, and live sessions before
        // applying any sync evidence so a fresh sync can never revive an
        // expired or fenced session.
        self.evict_expired(now_mono);
        let sync_freshness = send_time + self.config.freshness_window;
        if sync_freshness <= now_mono || self.requires_wake_reconciliation {
            return;
        }
        let Ok((local_lease_deadline, owner_user_id)) = self
            .active_lease(now_mono)
            .map(|lease| (lease.lease_deadline, lease.owner_user_id.clone()))
        else {
            return;
        };

        let u = self.config.clock_uncertainty;
        for outcome in valid_decisions {
            if !covered_sent_ids.contains(&outcome.decision_id) {
                continue;
            }
            let CoveredDecisionStatus::Valid {
                current_generation,
                proof_expires_at,
                lease_expires_at,
                session_expires_at,
            } = outcome.status
            else {
                continue;
            };
            if outcome.covered_sequence == 0
                || outcome.covered_sequence < self.last_applied_sequence
                || current_generation == 0
                || session_expires_at <= 0
                || session_expires_at > proof_expires_at
                || session_expires_at > lease_expires_at
            {
                continue;
            }
            let deadlines = (
                conservative_server_deadline(send_time, server_time_at, proof_expires_at, u),
                conservative_server_deadline(
                    send_time,
                    server_time_at,
                    lease_expires_at.min(resp_lease_expires_at),
                    u,
                ),
                conservative_server_deadline(send_time, server_time_at, session_expires_at, u),
            );

            let pending_ids: Vec<String> = self
                .pending
                .iter()
                .filter(|(_, p)| {
                    !p.cancel.is_cancelled()
                        && p.pending_deadline > now_mono
                        && p.decision
                            .as_ref()
                            .is_some_and(|d| d.decision_id == outcome.decision_id)
                })
                .map(|(id, _)| id.clone())
                .collect();
            for pid in pending_ids {
                let valid = self
                    .pending
                    .get(&pid)
                    .filter(|p| {
                        !p.cancel.is_cancelled()
                            && p.pending_deadline > now_mono
                            && p.coverage
                                .as_ref()
                                .is_none_or(|c| sync_freshness >= c.freshness_deadline)
                    })
                    .and_then(|p| p.decision.as_ref())
                    .filter(|d| {
                        d.decision_id == outcome.decision_id
                            && d.account_id == owner_user_id
                            && d.actor_id == owner_user_id
                            && d.binding.computer_id == self.computer_id
                            && d.binding.host_incarnation == self.host_incarnation
                            && d.binding.authority_epoch == self.authority_epoch
                            && d.binding.deployment_revision == self.deployment_revision
                            && !self.is_decision_locally_invalidated(
                                &d.decision_id,
                                &d.account_id,
                                &d.device_key_id,
                                d.authorization_generation,
                                &d.route_id,
                                d.route_kind,
                                d.binding.binding_revision,
                            )
                            && outcome.covered_sequence >= d.decision_sequence
                            && current_generation == d.authorization_generation
                    })
                    .map(|d| d.hard_session_cap);
                let Some(hard_cap) = valid else { continue };
                let (Ok(proof_dl), Ok(lease_dl), Ok(session_dl)) = &deadlines else {
                    self.revoke_decision_id(
                        &outcome.decision_id,
                        RouteFailureKind::FreshnessExpired,
                        now_mono,
                    );
                    continue;
                };
                let bounded_proof = (*proof_dl).min(hard_cap);
                let bounded_lease = (*lease_dl).min(local_lease_deadline);
                let bounded_session = (*session_dl).min(hard_cap);
                if sync_freshness
                    .min(bounded_proof)
                    .min(bounded_lease)
                    .min(bounded_session)
                    <= now_mono
                {
                    self.revoke_decision_id(
                        &outcome.decision_id,
                        RouteFailureKind::FreshnessExpired,
                        now_mono,
                    );
                    continue;
                }
                if let Some(p) = self.pending.get_mut(&pid) {
                    p.coverage = Some(CoverageProof {
                        covered_sequence: outcome.covered_sequence,
                        current_generation,
                        freshness_deadline: sync_freshness,
                        proof_deadline: bounded_proof,
                        lease_deadline: bounded_lease,
                        session_deadline: bounded_session,
                        session_expires_at,
                    });
                    p.notify.notify_waiters();
                }
            }

            let live_ids: Vec<String> = self
                .live
                .iter()
                .filter(|(_, s)| {
                    !s.cancel.is_cancelled()
                        && s.effective_deadline() > now_mono
                        && s.decision_id == outcome.decision_id
                })
                .map(|(id, _)| id.clone())
                .collect();
            for sid in live_ids {
                let ok = self.live.get(&sid).is_some_and(|s| {
                    let p = &s.principal;
                    !s.cancel.is_cancelled()
                        && s.effective_deadline() > now_mono
                        && sync_freshness >= s.freshness_deadline
                        && p.decision_id == outcome.decision_id
                        && p.account_id == owner_user_id
                        && p.actor_id == owner_user_id
                        && p.binding.computer_id == self.computer_id
                        && p.binding.host_incarnation == self.host_incarnation
                        && p.binding.authority_epoch == self.authority_epoch
                        && p.binding.deployment_revision == self.deployment_revision
                        && !self.is_decision_locally_invalidated(
                            &s.decision_id,
                            &p.account_id,
                            &p.device_key_id,
                            p.authorization_generation,
                            &p.route_id,
                            p.route_kind,
                            p.binding.binding_revision,
                        )
                        && outcome.covered_sequence >= s.decision_sequence
                        && current_generation == p.authorization_generation
                });
                if !ok {
                    continue;
                }
                let (Ok(proof_dl), Ok(lease_dl), Ok(session_dl)) = &deadlines else {
                    self.revoke_decision_id(
                        &outcome.decision_id,
                        RouteFailureKind::FreshnessExpired,
                        now_mono,
                    );
                    continue;
                };
                let mut expired = false;
                if let Some(s) = self.live.get_mut(&sid) {
                    let bounded_proof = (*proof_dl).min(s.hard_session_cap);
                    let bounded_lease = (*lease_dl).min(local_lease_deadline);
                    let bounded_session = (*session_dl).min(s.hard_session_cap);
                    if sync_freshness
                        .min(bounded_proof)
                        .min(bounded_lease)
                        .min(bounded_session)
                        <= now_mono
                    {
                        expired = true;
                    } else {
                        s.proof_deadline = bounded_proof;
                        s.lease_deadline = bounded_lease;
                        s.session_deadline = bounded_session;
                        s.freshness_deadline = sync_freshness;
                    }
                }
                if expired {
                    self.revoke_decision_id(
                        &outcome.decision_id,
                        RouteFailureKind::FreshnessExpired,
                        now_mono,
                    );
                }
            }
        }
        self.evict_expired(now_mono);
    }

    pub(super) fn build_sync_record(
        &self,
        send_time: Instant,
        snapshot_id: Option<String>,
        snapshot_revision: Option<u64>,
        page_cursor: Option<String>,
    ) -> SentSyncRecord {
        let mut covered_decisions = Vec::new();
        let mut covered_decision_ids = HashSet::new();
        for (pending_id, p) in &self.pending {
            if p.cancel.is_cancelled() || p.pending_deadline <= send_time {
                continue;
            }
            // Only include pending entries that have already yielded a redeemed
            // decision; pre-redemption pending work is reported via `activities`
            // and wakes immediate sync as soon as `attach_redeemed_decision` completes.
            if let Some(d) = &p.decision {
                covered_decision_ids.insert(d.decision_id.clone());
                covered_decisions.push(AuthorizationDecisionRef {
                    pending_id: Some(pending_id.clone()),
                    decision_id: Some(d.decision_id.clone()),
                    route_id: d.route_id.clone(),
                    route_kind: d.route_kind,
                    binding_revision: d.binding.binding_revision,
                    required_generation: Some(d.authorization_generation),
                    required_sequence: Some(d.decision_sequence),
                });
            }
        }
        for s in self
            .live
            .values()
            .filter(|s| !s.cancel.is_cancelled() && s.effective_deadline() > send_time)
        {
            covered_decision_ids.insert(s.decision_id.clone());
            covered_decisions.push(AuthorizationDecisionRef {
                pending_id: None,
                decision_id: Some(s.decision_id.clone()),
                route_id: s.principal.route_id.clone(),
                route_kind: s.principal.route_kind,
                binding_revision: s.principal.binding.binding_revision,
                required_generation: Some(s.principal.authorization_generation),
                required_sequence: Some(s.decision_sequence),
            });
        }
        let request = AuthorizationSyncRequest {
            sync_request_id: format!("sync-{}", Uuid::new_v4()),
            host_incarnation: self.host_incarnation.clone(),
            authority_epoch: self.authority_epoch.clone(),
            last_applied_sequence: self.last_applied_sequence,
            snapshot_id,
            snapshot_revision,
            page_cursor,
            covered_decisions,
            activities: self.binding_activities(),
        };
        SentSyncRecord {
            request,
            send_time,
            covered_decision_ids,
            sent_epoch: self.authority_epoch.clone(),
            sent_incarnation: self.host_incarnation.clone(),
            sent_wake_generation: self.wake_generation,
        }
    }
}

fn conservative_server_deadline(
    send_time_mono: Instant,
    server_time_at: i64,
    expires_at_unix: i64,
    clock_uncertainty: Duration,
) -> Result<Instant, RemoteSessionError> {
    let remaining = expires_at_unix.saturating_sub(server_time_at);
    if remaining <= 0 {
        return Err(err(
            RouteFailureKind::FreshnessExpired,
            "Server expiry timestamp is not in the future.",
        ));
    }
    let safe = Duration::from_secs(remaining as u64).saturating_sub(clock_uncertainty);
    if safe.is_zero() {
        return Err(err(
            RouteFailureKind::FreshnessExpired,
            "Server remaining validity does not exceed clock uncertainty.",
        ));
    }
    Ok(send_time_mono + safe)
}
