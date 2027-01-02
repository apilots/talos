#[path = "provider_ops.rs"]
mod provider_ops;

use talos_error::{ErrorCode, TalosError, TalosResult};
use uuid::Uuid;

use super::demand::ConnectorManager;
use super::provider::{EnsureTunnelRequest, ProviderError};
use super::types::{
    ActivityReportOutcome, DesiredHostTunnelState, DrainAckOutcome, HostActivityReport,
    HostDrainAck, HostReadinessReport, PlannedShutdownOutcome, PlannedShutdownRequest,
    PublishReadinessOutcome, ReconcileOutcome, StartupRecoveryReport, UnlinkOutcome,
};
use crate::store::{CleanupJobState, CleanupReason, RouteBindingState, StoredCleanupJob};

impl ConnectorManager {
    /// Reconcile a single Computer's `provisioning` binding against the injected provider.
    /// Serialized per Computer via `provider_gate` and executed outside `node_lock`, lifecycle
    /// locks, and SQLite transactions.
    pub async fn reconcile_provisioning(&self, node_id: &str) -> TalosResult<ReconcileOutcome> {
        let now = self.clock.now_secs();
        if let Some(until) = self.provider_paused_until() {
            return Ok(ReconcileOutcome::RateLimited {
                node_id: node_id.to_owned(),
                retry_after_secs: u64::try_from(until.saturating_sub(now)).unwrap_or(1),
            });
        }

        let gate = self.provider_gate(node_id);
        let _provider_guard = gate.lock().await;

        let (binding, has_demand) = {
            let lock = self.node_lock(node_id);
            let _guard = lock.lock().await;
            let Some(binding) = self.store.get_route_binding(node_id).await? else {
                return Ok(ReconcileOutcome::NothingPending {
                    node_id: node_id.to_owned(),
                });
            };
            if binding.state != RouteBindingState::Provisioning {
                return Ok(ReconcileOutcome::NothingPending {
                    node_id: node_id.to_owned(),
                });
            }
            let has_demand = self.live_demand_count(node_id) > 0;
            (binding, has_demand)
        };

        if !has_demand {
            if let Some(outcome) = self.reconcile_zero_demand_provisioning(&binding).await? {
                return Ok(outcome);
            }
        }

        let ensure_now = self.clock.now_secs();
        if let Some(until) = self.provider_paused_until() {
            return Ok(ReconcileOutcome::RateLimited {
                node_id: binding.node_id,
                retry_after_secs: u64::try_from(until.saturating_sub(ensure_now)).unwrap_or(1),
            });
        }

        if self.provisioner.managed_dispatch() {
            if !has_demand {
                let lock = self.node_lock(node_id);
                let _guard = lock.lock().await;
                if self.live_demand_count(node_id) == 0 {
                    let job = Self::build_abandoned_create_job(
                        &binding,
                        binding.tunnel_id.clone(),
                        binding.dns_record_ids.clone(),
                        "activation lost authorization",
                        self.clock.now_secs(),
                    );
                    if self.store.upsert_abandoned_create_cleanup_job(&job).await? {
                        self.credentials
                            .lock()
                            .expect("credentials mutex")
                            .remove(&binding.node_id, binding.revision);
                        self.clear_hint(&binding.node_id);
                    }
                }
                return Ok(ReconcileOutcome::NothingPending {
                    node_id: node_id.to_owned(),
                });
            }
            if let Err(err) = self.check_inventory(&binding.owner_user_id).await {
                return Ok(ReconcileOutcome::Failed {
                    node_id: node_id.to_owned(),
                    error: err.to_string(),
                });
            }
            let lock = self.node_lock(node_id);
            let _guard = lock.lock().await;
            if !self
                .store
                .get_route_binding(node_id)
                .await?
                .is_some_and(|current| {
                    current.state == RouteBindingState::Provisioning
                        && current.revision == binding.revision
                        && current.allocation_id == binding.allocation_id
                })
            {
                return Ok(ReconcileOutcome::NothingPending {
                    node_id: node_id.to_owned(),
                });
            }
        }
        if has_demand && self.live_demand_count(node_id) == 0 {
            return Ok(ReconcileOutcome::NothingPending {
                node_id: node_id.to_owned(),
            });
        }
        let req = EnsureTunnelRequest::for_binding(&binding);

        match self
            .call_provider("ensure_tunnel", self.provisioner.ensure_tunnel(req))
            .await
        {
            Ok(provisioned) => {
                let lock = self.node_lock(node_id);
                let _guard = lock.lock().await;
                let finish_now = self.clock.now_secs();
                if has_demand && self.live_demand_count(node_id) == 0 {
                    let job = Self::build_abandoned_create_job(
                        &binding,
                        Some(provisioned.tunnel_id.clone()),
                        provisioned.dns_record_ids,
                        "activation cancelled during provisioning",
                        finish_now,
                    );
                    let _ = self.store.upsert_abandoned_create_cleanup_job(&job).await?;
                    self.credentials
                        .lock()
                        .expect("credentials mutex")
                        .remove(&binding.node_id, binding.revision);
                    self.clear_hint(&binding.node_id);
                    return Ok(ReconcileOutcome::StaleFenced {
                        node_id: binding.node_id,
                        revision: binding.revision,
                        tunnel_id: provisioned.tunnel_id,
                    });
                }
                let updated = self
                    .store
                    .complete_route_binding_provisioning(
                        &binding.owner_user_id,
                        &binding.node_id,
                        binding.revision,
                        &provisioned.tunnel_id,
                        &provisioned.hostname,
                        &provisioned.dns_record_ids,
                        finish_now,
                    )
                    .await?;
                if updated.is_some() {
                    self.credentials.lock().expect("credentials mutex").insert(
                        binding.node_id.clone(),
                        binding.revision,
                        provisioned.connector_credential,
                        finish_now,
                    );
                    self.hint(&binding.node_id, binding.revision);
                    Ok(ReconcileOutcome::Provisioned {
                        node_id: binding.node_id,
                        revision: binding.revision,
                        tunnel_id: provisioned.tunnel_id,
                        hostname: provisioned.hostname,
                    })
                } else {
                    let job = Self::build_abandoned_create_job(
                        &binding,
                        Some(provisioned.tunnel_id.clone()),
                        provisioned.dns_record_ids,
                        "fenced during in-flight ensure_tunnel",
                        finish_now,
                    );
                    self.store.upsert_abandoned_create_cleanup_job(&job).await?;
                    Ok(ReconcileOutcome::StaleFenced {
                        node_id: binding.node_id,
                        revision: binding.revision,
                        tunnel_id: provisioned.tunnel_id,
                    })
                }
            }
            Err(ProviderError::RateLimited { retry_after_secs }) => {
                let pause_until = self
                    .clock
                    .now_secs()
                    .saturating_add(i64::try_from(retry_after_secs).unwrap_or(60));
                self.record_provider_pause(pause_until);
                Ok(ReconcileOutcome::RateLimited {
                    node_id: binding.node_id,
                    retry_after_secs,
                })
            }
            Err(err) => Ok(ReconcileOutcome::Failed {
                node_id: binding.node_id,
                error: err.to_string(),
            }),
        }
    }

    pub async fn reconcile_all_provisioning(
        &self,
        limit: usize,
    ) -> TalosResult<Vec<ReconcileOutcome>> {
        let pending = self.store.list_provisioning_bindings(limit).await?;
        let mut outcomes = Vec::with_capacity(pending.len());
        for binding in pending {
            let outcome = self.reconcile_provisioning(&binding.node_id).await?;
            let rate_limited = matches!(outcome, ReconcileOutcome::RateLimited { .. });
            outcomes.push(outcome);
            if rate_limited {
                break;
            }
        }
        Ok(outcomes)
    }

    /// Return the desired Tunnel state for an authenticated Host `route-state` pull.
    ///
    /// If the binding is `starting` or `ready` but the ephemeral connector secret was lost
    /// (for example after a Connections restart or cache eviction), reconciles on demand via
    /// verified same-revision `ensure_tunnel` without creating duplicate provider objects or
    /// publishing stale readiness.
    pub async fn desired_host_state(
        &self,
        owner_user_id: &str,
        node_id: &str,
    ) -> TalosResult<Option<DesiredHostTunnelState>> {
        let Some(binding) = self.store.get_route_binding(node_id).await? else {
            return Ok(None);
        };
        if binding.owner_user_id != owner_user_id {
            return Ok(None);
        }
        if binding.state == RouteBindingState::Starting
            && self.store.command_checkpoint(&binding).await?.stopped
        {
            return Ok(None);
        }
        match binding.state {
            RouteBindingState::Draining => Ok(Some(DesiredHostTunnelState::Drain {
                revision: binding.revision,
                allocation_id: binding.allocation_id,
            })),
            RouteBindingState::Provisioning | RouteBindingState::Retired => Ok(None),
            RouteBindingState::Starting | RouteBindingState::Ready => {
                let (Some(tunnel_id), Some(hostname)) =
                    (binding.tunnel_id.clone(), binding.hostname.clone())
                else {
                    return Ok(None);
                };
                let now = self.clock.now_secs();
                if let Some(secret) = self.credentials.lock().expect("credentials mutex").get(
                    node_id,
                    binding.revision,
                    now,
                ) {
                    return Ok(Some(DesiredHostTunnelState::Run {
                        revision: binding.revision,
                        allocation_id: binding.allocation_id,
                        tunnel_id,
                        hostname,
                        connector_credential: secret,
                    }));
                }

                // Serialize secret recovery per Computer via `provider_gate` so concurrent pulls
                // coalesce without holding `node_lock` across slow or hung provider I/O.
                let gate = self.provider_gate(node_id);
                let _provider_guard = gate.lock().await;

                // Re-read binding and cache under a brief per-node lock, then drop it before I/O.
                let (current, expected_tunnel_id, expected_hostname) = {
                    let lock = self.node_lock(node_id);
                    let _guard = lock.lock().await;

                    let Some(current) = self.store.get_route_binding(node_id).await? else {
                        return Ok(None);
                    };
                    if current.owner_user_id != owner_user_id {
                        return Ok(None);
                    }
                    match current.state {
                        RouteBindingState::Draining => {
                            return Ok(Some(DesiredHostTunnelState::Drain {
                                revision: current.revision,
                                allocation_id: current.allocation_id,
                            }));
                        }
                        RouteBindingState::Provisioning | RouteBindingState::Retired => {
                            return Ok(None);
                        }
                        RouteBindingState::Starting | RouteBindingState::Ready => {}
                    }
                    let (Some(expected_tunnel_id), Some(expected_hostname)) =
                        (current.tunnel_id.clone(), current.hostname.clone())
                    else {
                        return Ok(None);
                    };

                    let now = self.clock.now_secs();
                    if let Some(secret) = self.credentials.lock().expect("credentials mutex").get(
                        node_id,
                        current.revision,
                        now,
                    ) {
                        return Ok(Some(DesiredHostTunnelState::Run {
                            revision: current.revision,
                            allocation_id: current.allocation_id,
                            tunnel_id: expected_tunnel_id,
                            hostname: expected_hostname,
                            connector_credential: secret,
                        }));
                    }
                    (current, expected_tunnel_id, expected_hostname)
                };

                if self.provider_paused_until().is_some() {
                    return Err(TalosError::new(
                        ErrorCode::ServiceUnavailable,
                        "Tunnel provider is temporarily rate-limited.",
                    ));
                }

                // Credential recovery must never silently replace a missing object.
                let query = super::provider::InspectTunnelQuery::for_binding(&current);
                let owned = self
                    .call_provider(
                        "inspect_tunnel",
                        self.provisioner.inspect_tunnel(query.clone()),
                    )
                    .await
                    .map_err(|_| {
                        TalosError::new(
                            ErrorCode::ProviderUnavailable,
                            "Cannot verify Tunnel for credential recovery.",
                        )
                    })?
                    .is_some_and(|status| {
                        status.tunnel_id == expected_tunnel_id
                            && Self::verify_owned_tunnel_status(&status, &query).is_ok()
                    });
                if !owned {
                    return Err(TalosError::new(
                        ErrorCode::Conflict,
                        "Recovery requires the existing owned Tunnel.",
                    ));
                }
                // Verified same-revision provider re-ensure outside locks.
                let ensured = if self.provisioner.managed_dispatch() {
                    self.call_provider(
                        "recover_credential",
                        self.provisioner.recover_credential(query),
                    )
                    .await
                } else {
                    self.call_provider(
                        "ensure_tunnel",
                        self.provisioner
                            .ensure_tunnel(EnsureTunnelRequest::for_binding(&current)),
                    )
                    .await
                }
                .map_err(|err| match err {
                    ProviderError::RateLimited { retry_after_secs } => {
                        let until = self
                            .clock
                            .now_secs()
                            .saturating_add(i64::try_from(retry_after_secs).unwrap_or(60));
                        self.record_provider_pause(until);
                        TalosError::new(
                            ErrorCode::ServiceUnavailable,
                            "Tunnel provider rate-limited credential recovery.",
                        )
                    }
                    other => TalosError::new(
                        ErrorCode::ProviderUnavailable,
                        format!("Tunnel credential recovery failed: {other}"),
                    ),
                })?;

                // Reject mismatched/duplicate provider object before caching or returning.
                if ensured.tunnel_id != expected_tunnel_id || ensured.hostname != expected_hostname
                {
                    return Err(TalosError::new(
                        ErrorCode::Conflict,
                        "Provider returned a mismatched Tunnel object during same-revision recovery.",
                    ));
                }

                // Re-read binding under brief `node_lock` after provider I/O to fence concurrent
                // unlink, drain, rotation, or retirement.
                let lock = self.node_lock(node_id);
                let _guard = lock.lock().await;
                let Some(post) = self.store.get_route_binding(node_id).await? else {
                    return Ok(None);
                };
                if post.owner_user_id != owner_user_id {
                    return Ok(None);
                }
                if post.revision != current.revision
                    || post.allocation_id != current.allocation_id
                    || post.tunnel_id.as_deref() != Some(expected_tunnel_id.as_str())
                    || post.hostname.as_deref() != Some(expected_hostname.as_str())
                    || !matches!(
                        post.state,
                        RouteBindingState::Starting | RouteBindingState::Ready
                    )
                {
                    return Ok((post.state == RouteBindingState::Draining).then_some(
                        DesiredHostTunnelState::Drain {
                            revision: post.revision,
                            allocation_id: post.allocation_id,
                        },
                    ));
                }

                let finish_now = self.clock.now_secs();
                self.credentials.lock().expect("credentials mutex").insert(
                    post.node_id.clone(),
                    post.revision,
                    ensured.connector_credential.clone(),
                    finish_now,
                );
                Ok(Some(DesiredHostTunnelState::Run {
                    revision: post.revision,
                    allocation_id: post.allocation_id,
                    tunnel_id: expected_tunnel_id,
                    hostname: expected_hostname,
                    connector_credential: ensured.connector_credential,
                }))
            }
        }
    }

    pub async fn register_host_recovery(
        &self,
        owner_user_id: &str,
        node_id: &str,
        recovery_capable: bool,
    ) -> TalosResult<bool> {
        let now = self.clock.now_secs();
        self.store
            .set_route_binding_recovery_capable(owner_user_id, node_id, recovery_capable, now)
            .await
    }

    pub async fn publish_host_readiness(
        &self,
        report: HostReadinessReport,
    ) -> TalosResult<PublishReadinessOutcome> {
        let now = self.clock.now_secs();
        let updated = self
            .store
            .publish_route_binding_readiness(
                &report.owner_user_id,
                &report.node_id,
                report.revision,
                &report.allocation_id,
                &report.connector_incarnation,
                report.recovery_capable,
                now,
            )
            .await?;
        Ok(if updated.is_some() {
            PublishReadinessOutcome::Published
        } else {
            PublishReadinessOutcome::StaleRejected
        })
    }

    pub async fn report_host_disconnected(
        &self,
        owner_user_id: &str,
        node_id: &str,
        revision: u64,
    ) -> TalosResult<bool> {
        let now = self.clock.now_secs();
        self.store
            .mark_route_binding_disconnected(owner_user_id, node_id, revision, now)
            .await
    }

    pub async fn report_host_activity(
        &self,
        report: HostActivityReport,
    ) -> TalosResult<ActivityReportOutcome> {
        let now = self.clock.now_secs();
        let updated = self
            .store
            .update_route_binding_activity(
                &report.owner_user_id,
                &report.node_id,
                report.revision,
                report.activity_generation,
                report.pending_tunnel_work,
                report.active_tunnel_work,
                now,
            )
            .await?;
        Ok(if updated {
            ActivityReportOutcome::Updated
        } else {
            ActivityReportOutcome::StaleRejected
        })
    }

    pub async fn request_planned_shutdown(
        &self,
        req: PlannedShutdownRequest,
    ) -> TalosResult<PlannedShutdownOutcome> {
        let now = self.clock.now_secs();
        let Some(binding) = self.store.get_route_binding(&req.node_id).await? else {
            return Ok(PlannedShutdownOutcome::StaleRejected);
        };
        if binding.owner_user_id != req.owner_user_id
            || binding.revision != req.revision
            || !matches!(
                binding.state,
                RouteBindingState::Starting | RouteBindingState::Ready
            )
        {
            return Ok(PlannedShutdownOutcome::StaleRejected);
        }

        if let Some(handoff_secs) = req.update_handoff_secs.filter(|secs| *secs > 0) {
            let until = now.saturating_add(handoff_secs);
            self.store
                .set_route_binding_update_handoff(
                    &req.owner_user_id,
                    &req.node_id,
                    req.revision,
                    until,
                    now,
                )
                .await?;
            return Ok(PlannedShutdownOutcome::RetainedForUpdateHandoff);
        }

        if self.live_demand_count(&req.node_id) > 0
            || binding.pending_work_count > 0
            || binding.active_work_count > 0
        {
            return Ok(PlannedShutdownOutcome::Busy);
        }

        let job = StoredCleanupJob {
            job_id: format!("cln-{}", Uuid::new_v4().simple()),
            node_id: binding.node_id,
            owner_user_id: binding.owner_user_id,
            revision: binding.revision,
            allocation_id: binding.allocation_id,
            allocation_name: binding.allocation_name,
            tunnel_id: binding.tunnel_id,
            dns_record_ids: binding.dns_record_ids,
            reason: CleanupReason::PlannedShutdown,
            state: CleanupJobState::Pending,
            cutoff_at: now,
            attempts: 0,
            next_retry_at: now,
            last_error: None,
            created_at: now,
            updated_at: now,
        };
        let inserted = self.store.enqueue_cleanup_job(&job).await?;
        Ok(if inserted {
            PlannedShutdownOutcome::Enqueued
        } else {
            PlannedShutdownOutcome::AlreadyEnqueued
        })
    }

    pub async fn acknowledge_host_drain(&self, ack: HostDrainAck) -> TalosResult<DrainAckOutcome> {
        let now = self.clock.now_secs();
        if ack.remaining_work > 0 {
            let aborted = self
                .store
                .abort_planned_drain_on_live_work(
                    &ack.owner_user_id,
                    &ack.node_id,
                    ack.revision,
                    &ack.allocation_id,
                    ack.activity_generation,
                    ack.remaining_work,
                    now,
                )
                .await?;
            return Ok(if aborted {
                DrainAckOutcome::AbortedLiveWork
            } else {
                DrainAckOutcome::StaleRejected
            });
        }

        let advanced = self
            .store
            .advance_cleanup_job_after_drain_ack(
                &ack.owner_user_id,
                &ack.node_id,
                ack.revision,
                &ack.allocation_id,
                now,
            )
            .await?;
        Ok(if advanced {
            DrainAckOutcome::AcceptedForDeletion
        } else {
            DrainAckOutcome::StaleRejected
        })
    }

    pub async fn fence_and_unlink(
        &self,
        owner_user_id: &str,
        node_id: &str,
    ) -> TalosResult<UnlinkOutcome> {
        let lock = self.node_lock(node_id);
        let _guard = lock.lock().await;
        let now = self.clock.now_secs();
        self.demands
            .lock()
            .expect("demand mutex")
            .clear_node(node_id);
        self.clear_hint(node_id);

        let job_id = format!("cln-{}", Uuid::new_v4().simple());
        let fenced = self
            .store
            .fence_and_enqueue_unlink_cleanup(owner_user_id, node_id, &job_id, now)
            .await?;
        if let Some(binding) = fenced {
            self.credentials
                .lock()
                .expect("credentials mutex")
                .remove(&binding.node_id, binding.revision);
            Ok(UnlinkOutcome::FencedAndEnqueued {
                revision: binding.revision,
            })
        } else {
            Ok(UnlinkOutcome::NoActiveBinding)
        }
    }

    pub async fn reconcile_revoked_bindings(&self, limit: usize) -> TalosResult<usize> {
        let now = self.clock.now_secs();
        let fenced = self
            .store
            .reconcile_revoked_node_bindings(limit.max(1), now)
            .await?;
        for binding in &fenced {
            self.demands
                .lock()
                .expect("demand mutex")
                .clear_node(&binding.node_id);
            self.credentials
                .lock()
                .expect("credentials mutex")
                .remove(&binding.node_id, binding.revision);
            self.clear_hint(&binding.node_id);
            if let Some(authority) = self.dispatch.authority.get() {
                authority.invalidate_computer_incarnation(&binding.node_id, None);
            }
        }
        Ok(fenced.len())
    }

    pub async fn recover_on_startup(&self) -> TalosResult<StartupRecoveryReport> {
        let _ = self
            .reconcile_revoked_bindings(self.config.scan_page_limit)
            .await?;
        let reconciled = self
            .reconcile_all_provisioning(self.config.scan_page_limit)
            .await?;
        let provisioning_reconciled = reconciled
            .iter()
            .filter(|r| matches!(r, ReconcileOutcome::Provisioned { .. }))
            .count();

        let active_jobs = self.store.list_active_cleanup_jobs(1000).await?;
        let now = self.clock.now_secs();
        let stuck_cleanup_jobs = active_jobs
            .iter()
            .filter(|j| j.state == CleanupJobState::Stuck)
            .count();
        let max_orphan_age_secs = active_jobs
            .iter()
            .map(|j| now.saturating_sub(j.created_at).max(0))
            .max()
            .unwrap_or(0);

        Ok(StartupRecoveryReport {
            provisioning_reconciled,
            active_cleanup_jobs: active_jobs.len(),
            stuck_cleanup_jobs,
            max_orphan_age_secs,
        })
    }
}
