//! Control update application, sync planning, and snapshot pagination staging.

use std::collections::HashSet;
use std::time::Duration;

use talos_types::computer_routes::{
    AuthorizationSyncMode, AuthorizationSyncRequest, AuthorizationSyncResponse,
    ControlUpdatePayload, CoveredDecisionOutcome, CoveredDecisionStatus, HostControlUpdate,
    RouteFailureKind,
};
use talos_types::ConnectionAuth;
use tokio::time::Instant;

use super::state::{err, RegistryState};
use super::RemoteSessionError;

pub(super) struct SentSyncRecord {
    pub request: AuthorizationSyncRequest,
    pub send_time: Instant,
    pub covered_decision_ids: HashSet<String>,
    pub sent_epoch: String,
    pub sent_incarnation: String,
    pub sent_wake_generation: u64,
}

pub(super) enum SyncPlan {
    Idle,
    WaitUntil(Instant),
    RunNow {
        record: Box<SentSyncRecord>,
        lease_auth: ConnectionAuth,
        timeout: Duration,
    },
}

pub(super) enum SyncPageOutcome {
    Completed,
    NeedNextPage {
        next_record: Box<SentSyncRecord>,
        lease_auth: ConnectionAuth,
    },
}

pub(super) struct StagedSnapshot {
    snapshot_id: String,
    snapshot_revision: u64,
    watermark_sequence: u64,
    send_time: Instant,
    server_time_at: i64,
    lease_expires_at: i64,
    valid_decisions: Vec<CoveredDecisionOutcome>,
    pages_received: usize,
    covered_decision_ids: HashSet<String>,
    sent_epoch: String,
    sent_incarnation: String,
    sent_wake_generation: u64,
}

impl RegistryState {
    pub(super) fn apply_control_update(
        &mut self,
        update: HostControlUpdate,
        now_mono: Instant,
    ) -> Result<(bool, bool), RemoteSessionError> {
        update.validate()?;
        if update.computer_id != self.computer_id
            || update.host_incarnation != self.host_incarnation
            || update.authority_epoch != self.authority_epoch
        {
            return Err(err(
                RouteFailureKind::StaleAuthorityEpoch,
                "Control update does not match current Host authority.",
            ));
        }
        if update.sequence <= self.last_applied_sequence {
            return Ok((false, false));
        }
        let contiguous = update.sequence == self.last_applied_sequence + 1;
        if contiguous {
            self.last_applied_sequence = update.sequence;
        } else {
            self.needs_immediate_sync = true;
        }
        let request_sync = matches!(update.payload, ControlUpdatePayload::RequestSync);
        self.apply_update_payload(&update.payload, now_mono);
        if request_sync {
            self.needs_immediate_sync = true;
        }
        Ok((contiguous, !contiguous || request_sync))
    }

    pub(super) fn next_sync_plan(&mut self, now_mono: Instant) -> SyncPlan {
        self.evict_expired(now_mono);
        if !self.has_active_work() && !self.requires_wake_reconciliation {
            self.next_periodic_sync_at = None;
            self.needs_immediate_sync = false;
            return SyncPlan::Idle;
        }
        let Some(lease) = (!self.requires_fresh_authority)
            .then(|| self.lease.as_ref().filter(|l| l.lease_deadline > now_mono))
            .flatten()
        else {
            return SyncPlan::Idle;
        };
        if !self.needs_immediate_sync {
            if let Some(next_at) = self.next_periodic_sync_at {
                if next_at > now_mono {
                    return SyncPlan::WaitUntil(next_at);
                }
            }
        }
        let timeout = self.compute_sync_timeout(now_mono);
        let record = self.build_sync_record(now_mono, None, None, None);
        self.needs_immediate_sync = false;
        self.next_periodic_sync_at = Some(now_mono + self.config.sync_batch_interval);
        SyncPlan::RunNow {
            record: Box::new(record),
            lease_auth: lease.auth.clone(),
            timeout,
        }
    }

    pub(super) fn schedule_retry_after_failure(&mut self, now_mono: Instant) {
        self.staged_snapshot = None;
        if self.has_active_work() || self.requires_wake_reconciliation {
            let retry_at = now_mono + self.config.sync_retry_backoff;
            self.next_periodic_sync_at = Some(
                self.next_periodic_sync_at
                    .map_or(retry_at, |e| e.min(retry_at)),
            );
        }
    }

    pub(super) fn abort_staged_snapshot(&mut self) {
        self.staged_snapshot = None;
    }

    pub(super) fn apply_sync_page(
        &mut self,
        sent: &SentSyncRecord,
        mut response: AuthorizationSyncResponse,
        now_mono: Instant,
    ) -> Result<SyncPageOutcome, RemoteSessionError> {
        response.validate_against(&sent.request)?;
        if response.authority_epoch != self.authority_epoch
            || response.host_incarnation != self.host_incarnation
            || sent.sent_epoch != self.authority_epoch
            || sent.sent_incarnation != self.host_incarnation
            || sent.sent_wake_generation != self.wake_generation
        {
            self.staged_snapshot = None;
            return Err(err(
                RouteFailureKind::StaleAuthorityEpoch,
                "Sync response epoch, incarnation or wake generation is stale.",
            ));
        }

        // Apply restrictive updates and explicit denials immediately even on partial pages.
        for update in &response.updates {
            if update.computer_id == self.computer_id {
                self.apply_update_payload(&update.payload, now_mono);
            }
        }
        let mut valid_decisions = Vec::new();
        for outcome in std::mem::take(&mut response.decisions) {
            match outcome.status {
                CoveredDecisionStatus::Valid { .. } => valid_decisions.push(outcome),
                CoveredDecisionStatus::Denied { reason } => {
                    self.revoke_decision_id(&outcome.decision_id, reason, now_mono);
                }
                CoveredDecisionStatus::Unknown => {
                    self.revoke_decision_id(
                        &outcome.decision_id,
                        RouteFailureKind::AccessRevoked,
                        now_mono,
                    );
                }
            }
        }

        match response.mode {
            AuthorizationSyncMode::Incremental => {
                if response.next_cursor.is_some() {
                    return Err(err(
                        RouteFailureKind::MalformedDiscovery,
                        "Incremental sync cannot require pagination.",
                    ));
                }
                if response.watermark_sequence < self.last_applied_sequence {
                    return Err(err(
                        RouteFailureKind::StaleAuthorityEpoch,
                        "Incremental watermark regressed below local invalidations.",
                    ));
                }
                if sent.send_time + self.config.freshness_window <= now_mono {
                    return Err(err(
                        RouteFailureKind::FreshnessExpired,
                        "Late sync response arrived after freshness window elapsed.",
                    ));
                }
                self.last_applied_sequence =
                    self.last_applied_sequence.max(response.watermark_sequence);
                self.requires_wake_reconciliation = false;
                self.apply_valid_decisions(
                    &valid_decisions,
                    &sent.covered_decision_ids,
                    sent.send_time,
                    response.server_time_at,
                    response.lease_expires_at,
                    now_mono,
                );
                Ok(SyncPageOutcome::Completed)
            }
            AuthorizationSyncMode::FullSnapshot => {
                self.apply_full_snapshot_page(sent, response, valid_decisions, now_mono)
            }
        }
    }

    fn apply_full_snapshot_page(
        &mut self,
        sent: &SentSyncRecord,
        response: AuthorizationSyncResponse,
        valid_decisions: Vec<CoveredDecisionOutcome>,
        now_mono: Instant,
    ) -> Result<SyncPageOutcome, RemoteSessionError> {
        let snapshot_id = response
            .snapshot_id
            .clone()
            .ok_or_else(|| err(RouteFailureKind::MalformedDiscovery, "Missing snapshotId."))?;
        let snapshot_revision = response.snapshot_revision.unwrap_or(0);
        if snapshot_revision == 0 || snapshot_revision < self.last_snapshot_revision {
            self.staged_snapshot = None;
            return Err(err(
                RouteFailureKind::StaleAuthorityEpoch,
                "FullSnapshot revision is invalid or superseded.",
            ));
        }

        let staged = match self.staged_snapshot.take() {
            Some(mut existing) => {
                if existing.snapshot_id != snapshot_id
                    || existing.snapshot_revision != snapshot_revision
                    || existing.watermark_sequence != response.watermark_sequence
                    || existing.sent_epoch != self.authority_epoch
                    || existing.sent_incarnation != self.host_incarnation
                    || existing.sent_wake_generation != self.wake_generation
                {
                    return Err(err(
                        RouteFailureKind::StaleAuthorityEpoch,
                        "FullSnapshot metadata changed mid-pagination.",
                    ));
                }
                existing.pages_received += 1;
                if existing.pages_received > self.config.max_snapshot_pages {
                    return Err(err(
                        RouteFailureKind::MalformedDiscovery,
                        "FullSnapshot exceeded maximum page limit.",
                    ));
                }
                existing.valid_decisions.extend(valid_decisions);
                existing
            }
            None => StagedSnapshot {
                snapshot_id: snapshot_id.clone(),
                snapshot_revision,
                watermark_sequence: response.watermark_sequence,
                send_time: sent.send_time,
                server_time_at: response.server_time_at,
                lease_expires_at: response.lease_expires_at,
                valid_decisions,
                pages_received: 1,
                covered_decision_ids: sent.covered_decision_ids.clone(),
                sent_epoch: sent.sent_epoch.clone(),
                sent_incarnation: sent.sent_incarnation.clone(),
                sent_wake_generation: sent.sent_wake_generation,
            },
        };

        if let Some(next_cursor) = response.next_cursor {
            if staged.pages_received >= self.config.max_snapshot_pages {
                return Err(err(
                    RouteFailureKind::MalformedDiscovery,
                    "FullSnapshot pagination exceeded page budget.",
                ));
            }
            let lease_auth = self.active_lease(now_mono)?.auth.clone();
            let next_record = self.build_sync_record(
                staged.send_time,
                Some(snapshot_id),
                Some(snapshot_revision),
                Some(next_cursor),
            );
            self.staged_snapshot = Some(staged);
            return Ok(SyncPageOutcome::NeedNextPage {
                next_record: Box::new(next_record),
                lease_auth,
            });
        }

        if staged.watermark_sequence < self.last_applied_sequence {
            return Err(err(
                RouteFailureKind::StaleAuthorityEpoch,
                "FullSnapshot watermark regressed below local invalidations.",
            ));
        }
        if staged.send_time + self.config.freshness_window <= now_mono {
            return Err(err(
                RouteFailureKind::FreshnessExpired,
                "Completed FullSnapshot arrived after freshness window elapsed.",
            ));
        }
        self.last_applied_sequence = self.last_applied_sequence.max(staged.watermark_sequence);
        self.last_snapshot_revision = staged.snapshot_revision;
        self.requires_wake_reconciliation = false;
        self.apply_valid_decisions(
            &staged.valid_decisions,
            &staged.covered_decision_ids,
            staged.send_time,
            staged.server_time_at,
            staged.lease_expires_at,
            now_mono,
        );
        Ok(SyncPageOutcome::Completed)
    }

    fn compute_sync_timeout(&self, now_mono: Instant) -> Duration {
        let mut timeout = self.config.sync_timeout;
        if let Some(earliest) = self.next_expiry_deadline() {
            let remaining = earliest.saturating_duration_since(now_mono);
            if !remaining.is_zero() {
                timeout = timeout.min(remaining);
            }
        }
        timeout.max(Duration::from_millis(1))
    }
}
