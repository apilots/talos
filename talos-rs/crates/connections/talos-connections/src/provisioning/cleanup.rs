#[path = "cleanup_provider.rs"]
mod cleanup_provider;

use std::collections::HashSet;

use sha2::{Digest, Sha256};
use talos_error::TalosResult;
use uuid::Uuid;

use super::allocation::deterministic_allocation_name;
use super::demand::ConnectorManager;
use super::provider::ProviderError;
use super::types::{CleanupCandidate, CleanupRunReport, CleanupScanReport};
use crate::store::{
    ClaimCleanupResult, CleanupJobState, CleanupReason, RecoverDrainingResult, ReserveBindingInput,
    ReserveBindingResult, RouteBindingState, StoredCleanupJob, StoredRouteBinding,
};

impl ConnectorManager {
    /// Bounded cleanup scan over active bindings.
    ///
    /// - Healthy online silent connectors stay warm when `online_idle_retirement_secs` is `None`.
    /// - Disconnected (`120 min`) and never-connected (`60 min`) require expired leases,
    ///   `recovery_capable == true`, zero live work/demand, and no active update handoff window.
    /// - In dry-run mode (or when cleanup is disabled), reports candidates only and enqueues 0 jobs.
    pub async fn scan_cleanup_candidates(
        &self,
        expired_lease_nodes: &HashSet<String>,
    ) -> TalosResult<CleanupScanReport> {
        self.scan_page(expired_lease_nodes, None).await
    }

    pub(super) async fn scan_with_directory(
        &self,
        directory: &crate::ConnectionsDirectory,
    ) -> TalosResult<CleanupScanReport> {
        self.scan_page(&HashSet::new(), Some(directory)).await
    }

    async fn scan_page(
        &self,
        expired: &HashSet<String>,
        directory: Option<&crate::ConnectionsDirectory>,
    ) -> TalosResult<CleanupScanReport> {
        let now = self.clock.now_secs();
        let (enabled, dry_run) = self.cleanup_mode();
        let report_only = !enabled || dry_run;

        let page_limit = self.config.scan_page_limit.max(1);
        if !report_only {
            let _ = self.reconcile_revoked_bindings(page_limit).await?;
        }
        let start_cursor = self.scan_cursor.lock().expect("scan_cursor mutex").clone();
        let mut bindings = self
            .store
            .list_route_bindings_page(start_cursor.as_deref(), page_limit)
            .await?;
        if bindings.is_empty() && start_cursor.is_some() {
            // Tail rows were retired since last scan; wrap immediately to first page.
            bindings = self
                .store
                .list_route_bindings_page(None, page_limit)
                .await?;
        }
        let mut observed = HashSet::new();
        let expired_lease_nodes = if let Some(directory) = directory {
            for b in &mut bindings {
                if directory
                    .live_lease_snapshot(&b.node_id, &b.owner_user_id)
                    .await
                    .is_none()
                {
                    if !report_only
                        && b.recovery_capable
                        && (b.disconnected_since.is_none()
                            || b.pending_work_count != 0
                            || b.active_work_count != 0)
                        && matches!(
                            b.state,
                            RouteBindingState::Ready
                                | RouteBindingState::Starting
                                | RouteBindingState::Draining
                        )
                    {
                        if !self.store.observe_expired_binding(b, now).await? {
                            continue;
                        }
                        b.disconnected_since.get_or_insert(now);
                        b.pending_work_count = 0;
                        b.active_work_count = 0;
                    }
                    observed.insert(b.node_id.clone());
                }
            }
            &observed
        } else {
            expired
        };
        let mut candidates = Vec::new();
        let mut enqueued_jobs = 0usize;
        let mut last_evaluated: Option<String> = None;
        let mut hit_job_budget = false;

        for binding in &bindings {
            if candidates.len() >= self.config.scan_job_budget {
                hit_job_budget = true;
                break;
            }
            last_evaluated = Some(binding.node_id.clone());
            if binding.state == RouteBindingState::Draining {
                let active_job = self
                    .store
                    .get_active_cleanup_job(&binding.node_id, binding.revision)
                    .await?;
                if let Some(active) = active_job {
                    if active.state == CleanupJobState::DrainingHost
                        && now >= active.next_retry_at
                        && expired_lease_nodes.contains(&binding.node_id)
                        && binding.pending_work_count == 0
                        && binding.active_work_count == 0
                        && (active.reason == CleanupReason::PlannedShutdown
                            || binding
                                .update_handoff_until
                                .is_none_or(|until| now >= until))
                    {
                        candidates.push(CleanupCandidate {
                            node_id: binding.node_id.clone(),
                            owner_user_id: binding.owner_user_id.clone(),
                            revision: binding.revision,
                            allocation_id: binding.allocation_id.clone(),
                            reason: active.reason,
                            cutoff_at: active.next_retry_at,
                        });
                    }
                    continue;
                }
                let cutoff = binding
                    .updated_at
                    .saturating_add(self.config.host_drain_timeout_secs.max(1));
                if expired_lease_nodes.contains(&binding.node_id)
                    && now >= cutoff
                    && self.live_demand_count(&binding.node_id) == 0
                    && binding.pending_work_count == 0
                    && binding.active_work_count == 0
                    && binding
                        .update_handoff_until
                        .is_none_or(|until| now >= until)
                {
                    candidates.push(CleanupCandidate {
                        node_id: binding.node_id.clone(),
                        owner_user_id: binding.owner_user_id.clone(),
                        revision: binding.revision,
                        allocation_id: binding.allocation_id.clone(),
                        reason: CleanupReason::DisconnectedTimeout,
                        cutoff_at: cutoff,
                    });
                    if !report_only {
                        let job = StoredCleanupJob {
                            job_id: format!("cln-{}", Uuid::new_v4().simple()),
                            node_id: binding.node_id.clone(),
                            owner_user_id: binding.owner_user_id.clone(),
                            revision: binding.revision,
                            allocation_id: binding.allocation_id.clone(),
                            allocation_name: binding.allocation_name.clone(),
                            tunnel_id: binding.tunnel_id.clone(),
                            dns_record_ids: binding.dns_record_ids.clone(),
                            reason: CleanupReason::DisconnectedTimeout,
                            state: CleanupJobState::Pending,
                            cutoff_at: cutoff,
                            attempts: 0,
                            next_retry_at: now,
                            last_error: Some(
                                "orphaned draining binding recovered after lease expiry".to_owned(),
                            ),
                            created_at: now,
                            updated_at: now,
                        };
                        if self.store.enqueue_cleanup_job(&job).await? {
                            enqueued_jobs += 1;
                        }
                    }
                }
                continue;
            }
            let Some((reason, cutoff_at)) =
                self.evaluate_cleanup_candidate(binding, expired_lease_nodes, now)
            else {
                continue;
            };
            candidates.push(CleanupCandidate {
                node_id: binding.node_id.clone(),
                owner_user_id: binding.owner_user_id.clone(),
                revision: binding.revision,
                allocation_id: binding.allocation_id.clone(),
                reason,
                cutoff_at,
            });
            if !report_only {
                let job = StoredCleanupJob {
                    job_id: format!("cln-{}", Uuid::new_v4().simple()),
                    node_id: binding.node_id.clone(),
                    owner_user_id: binding.owner_user_id.clone(),
                    revision: binding.revision,
                    allocation_id: binding.allocation_id.clone(),
                    allocation_name: binding.allocation_name.clone(),
                    tunnel_id: binding.tunnel_id.clone(),
                    dns_record_ids: binding.dns_record_ids.clone(),
                    reason,
                    state: CleanupJobState::Pending,
                    cutoff_at,
                    attempts: 0,
                    next_retry_at: now,
                    last_error: None,
                    created_at: now,
                    updated_at: now,
                };
                if self.store.enqueue_cleanup_job(&job).await? {
                    enqueued_jobs += 1;
                }
            }
        }

        let next_cursor = if hit_job_budget || bindings.len() >= page_limit {
            last_evaluated
        } else {
            None
        };
        *self.scan_cursor.lock().expect("scan_cursor mutex") = next_cursor;

        Ok(CleanupScanReport {
            scanned_bindings: bindings.len(),
            candidates,
            enqueued_jobs,
            dry_run: report_only,
        })
    }

    /// Process up to `max_jobs` due cleanup jobs from the durable journal.
    /// Rechecks `cleanup_enabled && !cleanup_dry_run` at dequeue and honors shared 429 pauses.
    /// Never holds a SQLite transaction across provider I/O.
    pub async fn process_cleanup_jobs(&self, max_jobs: usize) -> TalosResult<CleanupRunReport> {
        let mut report = CleanupRunReport::default();
        let (enabled, dry_run) = self.cleanup_mode();
        if !enabled || dry_run {
            report.skipped_disabled_or_dry_run = true;
            return Ok(report);
        }

        let now = self.clock.now_secs();
        if self.provider_paused_until().is_some() {
            report.rate_limit_paused = true;
            return Ok(report);
        }

        let due = self
            .store
            .list_due_cleanup_jobs(now, max_jobs.max(1))
            .await?;
        for job in due {
            if self.provider_paused_until().is_some() {
                report.rate_limit_paused = true;
                break;
            }
            report.processed += 1;
            self.process_single_cleanup_job(job, &mut report).await?;
        }
        self.prune_expired_hints();

        let active = self.store.list_active_cleanup_jobs(1000).await?;
        let now_after = self.clock.now_secs();
        report.max_orphan_age_secs = active
            .iter()
            .map(|j| now_after.saturating_sub(j.created_at).max(0))
            .max()
            .unwrap_or(0);

        Ok(report)
    }

    fn evaluate_cleanup_candidate(
        &self,
        binding: &StoredRouteBinding,
        expired_lease_nodes: &HashSet<String>,
        now: i64,
    ) -> Option<(CleanupReason, i64)> {
        if matches!(
            binding.state,
            RouteBindingState::Provisioning
                | RouteBindingState::Draining
                | RouteBindingState::Retired
        ) {
            return None;
        }
        if binding
            .update_handoff_until
            .is_some_and(|until| now < until)
        {
            return None;
        }
        if self.live_demand_count(&binding.node_id) > 0
            || binding.pending_work_count > 0
            || binding.active_work_count > 0
        {
            return None;
        }

        if binding.state == RouteBindingState::Starting && binding.last_connected_at.is_none() {
            let cutoff = binding
                .created_at
                .saturating_add(self.config.never_connected_timeout_secs);
            if binding.recovery_capable
                && expired_lease_nodes.contains(&binding.node_id)
                && now >= cutoff
            {
                return Some((CleanupReason::NeverConnectedTimeout, cutoff));
            }
            return None;
        }

        if let Some(disconnected_since) = binding.disconnected_since {
            let cutoff = disconnected_since.saturating_add(self.config.disconnected_timeout_secs);
            if binding.recovery_capable
                && expired_lease_nodes.contains(&binding.node_id)
                && now >= cutoff
            {
                return Some((CleanupReason::DisconnectedTimeout, cutoff));
            }
            return None;
        }

        if let Some(idle_threshold) = self.config.online_idle_retirement_secs {
            if binding.state == RouteBindingState::Ready {
                if let Some(last_activity) = binding.last_activity_at {
                    let cutoff = last_activity.saturating_add(idle_threshold);
                    if now >= cutoff {
                        return Some((CleanupReason::IdleExperiment, cutoff));
                    }
                }
            }
        }

        None
    }

    async fn process_single_cleanup_job(
        &self,
        mut job: StoredCleanupJob,
        report: &mut CleanupRunReport,
    ) -> TalosResult<()> {
        if job.state == CleanupJobState::Pending {
            let lock = self.node_lock(&job.node_id);
            let _guard = lock.lock().await;
            let now = self.clock.now_secs();
            let mut has_live_demand = self.live_demand_count(&job.node_id) > 0
                || self
                    .dispatch
                    .authority
                    .get()
                    .is_some_and(|a| a.retains_tunnel(&job.node_id, job.revision));
            if job.reason == CleanupReason::IdleExperiment {
                let current = self.store.get_route_binding(&job.node_id).await?;
                has_live_demand |= !current.is_some_and(|b| {
                    self.evaluate_cleanup_candidate(&b, &HashSet::new(), now)
                        == Some((job.reason, job.cutoff_at))
                });
            }
            let next_state = match job.reason {
                CleanupReason::PlannedShutdown | CleanupReason::IdleExperiment => {
                    CleanupJobState::DrainingHost
                }
                CleanupReason::DisconnectedTimeout
                | CleanupReason::NeverConnectedTimeout
                | CleanupReason::Unlinked
                | CleanupReason::AbandonedCreate => CleanupJobState::DeletingProvider,
            };
            let claim_next_retry_at = if next_state == CleanupJobState::DrainingHost {
                now.saturating_add(self.config.host_drain_timeout_secs.max(1))
            } else {
                now
            };
            match self
                .store
                .claim_cleanup_job(
                    &job.job_id,
                    has_live_demand,
                    next_state,
                    claim_next_retry_at,
                    now,
                )
                .await?
            {
                ClaimCleanupResult::Claimed(claimed) => {
                    self.credentials
                        .lock()
                        .expect("credentials mutex")
                        .remove(&claimed.node_id, claimed.revision);
                    if claimed.state == CleanupJobState::DeletingProvider {
                        self.clear_hint(&claimed.node_id);
                    }
                    job = *claimed;
                }
                ClaimCleanupResult::CancelledStale
                | ClaimCleanupResult::CancelledHostReturned
                | ClaimCleanupResult::CancelledLiveWork => {
                    report.cancelled += 1;
                    return Ok(());
                }
                ClaimCleanupResult::NotPending => return Ok(()),
            }
        }

        if job.state == CleanupJobState::DrainingHost {
            let now = self.clock.now_secs();
            if now < job.next_retry_at {
                report.awaiting_host_drain += 1;
                return Ok(());
            }
            let lock = self.node_lock(&job.node_id);
            let _guard = lock.lock().await;
            let now = self.clock.now_secs();
            if now < job.next_retry_at {
                report.awaiting_host_drain += 1;
                return Ok(());
            }
            let authority_retains = self
                .dispatch
                .authority
                .get()
                .is_some_and(|a| a.retains_tunnel(&job.node_id, job.revision));
            let retry_defer_secs = self.config.host_drain_timeout_secs.max(1);
            match self
                .store
                .recover_expired_draining_host_job(
                    &job.job_id,
                    authority_retains,
                    retry_defer_secs,
                    now,
                )
                .await?
            {
                RecoverDrainingResult::TransitionedToDeleting(updated) => {
                    self.credentials
                        .lock()
                        .expect("credentials mutex")
                        .remove(&updated.node_id, updated.revision);
                    self.clear_hint(&updated.node_id);
                    if let Some(authority) = self.dispatch.authority.get() {
                        authority.invalidate_computer_incarnation(&updated.node_id, None);
                    }
                    job = *updated;
                }
                RecoverDrainingResult::DeferredLeaseLive
                | RecoverDrainingResult::DeferredLiveWork => {
                    report.awaiting_host_drain += 1;
                    return Ok(());
                }
                RecoverDrainingResult::CancelledStale => {
                    report.cancelled += 1;
                    return Ok(());
                }
                RecoverDrainingResult::NotDueOrNotDraining => return Ok(()),
            }
        }

        let gate = self.provider_gate(&job.node_id);
        let _provider_guard = gate.lock().await;

        {
            let lock = self.node_lock(&job.node_id);
            let _guard = lock.lock().await;
            let (enabled, dry_run) = self.cleanup_mode();
            if !enabled || dry_run {
                report.skipped_disabled_or_dry_run = true;
                return Ok(());
            }
            if self.provider_paused_until().is_some() {
                report.rate_limit_paused = true;
                return Ok(());
            }
            let check_now = self.clock.now_secs();
            let Some(fresh_job) = self.store.get_cleanup_job(&job.job_id).await? else {
                return Ok(());
            };
            if fresh_job.state != CleanupJobState::DeletingProvider
                || fresh_job.next_retry_at > check_now
            {
                return Ok(());
            }
            job = fresh_job;

            if let Some(binding) = self.store.get_route_binding(&job.node_id).await? {
                if binding.revision == job.revision {
                    if binding.owner_user_id != job.owner_user_id
                        || binding.allocation_id != job.allocation_id
                    {
                        self.store
                            .cancel_cleanup_job(
                                &job.job_id,
                                "stale owner or allocation mismatch before deletion",
                                check_now,
                            )
                            .await?;
                        report.cancelled += 1;
                        return Ok(());
                    }
                    if matches!(
                        binding.state,
                        RouteBindingState::Provisioning
                            | RouteBindingState::Starting
                            | RouteBindingState::Ready
                    ) {
                        self.store
                            .cancel_cleanup_job(
                                &job.job_id,
                                "same-revision binding is active; deletion fenced",
                                check_now,
                            )
                            .await?;
                        report.cancelled += 1;
                        return Ok(());
                    }
                    if binding.state == RouteBindingState::Retired
                        && job.reason != CleanupReason::AbandonedCreate
                    {
                        return Ok(());
                    }
                    if let (Some(j_tid), Some(b_tid)) =
                        (job.tunnel_id.as_deref(), binding.tunnel_id.as_deref())
                    {
                        if j_tid != b_tid {
                            self.store
                                .update_cleanup_job_progress(
                                    &job.job_id,
                                    job.tunnel_id.as_deref(),
                                    &job.dns_record_ids,
                                    CleanupJobState::Stuck,
                                    job.attempts.saturating_add(1),
                                    i64::MAX,
                                    Some("tunnel_id mismatch between cleanup job and binding"),
                                    check_now,
                                )
                                .await?;
                            report.stuck += 1;
                            return Ok(());
                        }
                    }
                    if job.tunnel_id.is_none() && binding.tunnel_id.is_some() {
                        job.tunnel_id = binding.tunnel_id;
                    }
                    Self::merge_unique_dns_ids(&mut job.dns_record_ids, binding.dns_record_ids);
                }
            }
        }

        let deletion_result = self.execute_provider_deletion(&mut job).await;

        let lock = self.node_lock(&job.node_id);
        let _guard = lock.lock().await;
        match deletion_result {
            Ok(()) => {
                let done_now = self.clock.now_secs();
                let reopen_requested = self
                    .store
                    .complete_cleanup_job_and_retire_binding(
                        &job.job_id,
                        &job.node_id,
                        &job.owner_user_id,
                        job.revision,
                        done_now,
                    )
                    .await?;
                self.credentials
                    .lock()
                    .expect("credentials mutex")
                    .remove(&job.node_id, job.revision);
                self.clear_hint(&job.node_id);
                if job.reason == CleanupReason::Unlinked {
                    self.demands
                        .lock()
                        .expect("demand mutex")
                        .clear_node(&job.node_id);
                }
                report.completed += 1;
                if reopen_requested
                    && job.reason != CleanupReason::Unlinked
                    && self.live_demand_count(&job.node_id) > 0
                {
                    let allocation_id = format!("alloc-{}", Uuid::new_v4().simple());
                    if let ReserveBindingResult::Reserved(_) = self
                        .store
                        .reserve_route_binding(ReserveBindingInput {
                            node_id: &job.node_id,
                            owner_user_id: &job.owner_user_id,
                            allocation_id: &allocation_id,
                            allocation_name_fn: deterministic_allocation_name,
                            deployment_effective_max_slots: self
                                .config
                                .effective_deployment_max_slots(),
                            per_owner_max_slots: self.config.per_owner_max_slots,
                            now: done_now,
                        })
                        .await?
                    {
                        report.reopened_nodes.push(job.node_id);
                    }
                }
            }
            Err(ProviderError::RateLimited { retry_after_secs }) => {
                let err_now = self.clock.now_secs();
                let next_retry =
                    err_now.saturating_add(i64::try_from(retry_after_secs).unwrap_or(60));
                self.record_provider_pause(next_retry);
                let attempts = job.attempts.saturating_add(1);
                self.store
                    .update_cleanup_job_progress(
                        &job.job_id,
                        job.tunnel_id.as_deref(),
                        &job.dns_record_ids,
                        CleanupJobState::DeletingProvider,
                        attempts,
                        next_retry,
                        Some(&format!("rate limited ({retry_after_secs}s)")),
                        err_now,
                    )
                    .await?;
                report.retried += 1;
                report.rate_limit_paused = true;
            }
            Err(ProviderError::UnownedResource { reason }) => {
                let err_now = self.clock.now_secs();
                let attempts = job.attempts.saturating_add(1);
                self.store
                    .update_cleanup_job_progress(
                        &job.job_id,
                        job.tunnel_id.as_deref(),
                        &job.dns_record_ids,
                        CleanupJobState::Stuck,
                        attempts,
                        i64::MAX,
                        Some(&format!("unowned resource skipped: {reason}")),
                        err_now,
                    )
                    .await?;
                report.stuck += 1;
            }
            Err(err) => {
                let err_now = self.clock.now_secs();
                let attempts = job.attempts.saturating_add(1);
                if attempts >= self.config.max_cleanup_attempts {
                    self.store
                        .update_cleanup_job_progress(
                            &job.job_id,
                            job.tunnel_id.as_deref(),
                            &job.dns_record_ids,
                            CleanupJobState::Stuck,
                            attempts,
                            i64::MAX,
                            Some(&err.to_string()),
                            err_now,
                        )
                        .await?;
                    report.stuck += 1;
                } else {
                    let backoff = self.compute_backoff_secs(&job.job_id, attempts);
                    let next_retry = err_now.saturating_add(i64::try_from(backoff).unwrap_or(300));
                    self.store
                        .update_cleanup_job_progress(
                            &job.job_id,
                            job.tunnel_id.as_deref(),
                            &job.dns_record_ids,
                            CleanupJobState::DeletingProvider,
                            attempts,
                            next_retry,
                            Some(&err.to_string()),
                            err_now,
                        )
                        .await?;
                    report.retried += 1;
                }
            }
        }
        Ok(())
    }

    fn compute_backoff_secs(&self, job_id: &str, attempts: u32) -> u64 {
        let shift = attempts.saturating_sub(1).min(10);
        let exp = self
            .config
            .base_backoff_secs
            .saturating_mul(1u64 << shift)
            .min(self.config.max_backoff_secs);
        let mut hasher = Sha256::new();
        hasher.update(job_id.as_bytes());
        hasher.update(attempts.to_le_bytes());
        let digest = hasher.finalize();
        let jitter_span = (exp / 4).max(1);
        let jitter = u64::from(digest[0]) % jitter_span;
        exp.saturating_add(jitter).min(self.config.max_backoff_secs)
    }
}
