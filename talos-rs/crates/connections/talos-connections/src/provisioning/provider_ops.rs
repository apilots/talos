use std::future::Future;
use std::sync::{Arc, Weak};
use std::time::Duration;

use talos_error::TalosResult;
use tokio::sync::Mutex as AsyncMutex;
use uuid::Uuid;

use crate::provisioning::demand::ConnectorManager;
use crate::provisioning::provider::{
    InspectTunnelQuery, ProviderError, ProviderTunnelStatus, MAX_PROVIDER_CALL_TIMEOUT,
};
use crate::provisioning::types::ReconcileOutcome;
use crate::store::{
    CleanupJobState, CleanupReason, RouteBindingState, StoredCleanupJob, StoredRouteBinding,
};

impl ConnectorManager {
    /// Per-Computer async guard that serializes slow provider I/O without holding `node_lock`,
    /// lifecycle locks, or SQLite transactions. Backed by weak references so idle nodes retain
    /// zero map entries.
    ///
    /// Lock ordering invariant: always acquire `provider_gate` before any brief `node_lock`, and
    /// always drop `node_lock` before awaiting provider I/O.
    pub(in crate::provisioning) fn provider_gate(&self, node_id: &str) -> Arc<AsyncMutex<()>> {
        let mut gates = self.provider_gates.lock().expect("provider_gates mutex");
        if gates.len() >= 64 {
            gates.retain(|_, weak| weak.strong_count() > 0);
        }
        if let Some(existing) = gates.get(node_id).and_then(Weak::upgrade) {
            return existing;
        }
        let gate = Arc::new(AsyncMutex::new(()));
        gates.insert(node_id.to_owned(), Arc::downgrade(&gate));
        gate
    }

    pub(in crate::provisioning) fn provider_call_timeout(&self) -> Duration {
        self.provisioner
            .call_timeout()
            .clamp(Duration::from_millis(1), MAX_PROVIDER_CALL_TIMEOUT)
    }

    /// Execute a single provider I/O future with a bounded wall-clock timeout.
    /// Must never be called while holding `node_lock`, lifecycle locks, or a SQLite transaction.
    pub(in crate::provisioning) async fn call_provider<T, F>(
        &self,
        op_name: &'static str,
        fut: F,
    ) -> Result<T, ProviderError>
    where
        F: Future<Output = Result<T, ProviderError>>,
    {
        self.admit_call(op_name)?;
        let timeout = self.provider_call_timeout();
        match tokio::time::timeout(timeout, fut).await {
            Ok(result) => {
                if let Err(ProviderError::RateLimited { retry_after_secs }) = &result {
                    self.record_provider_pause(
                        self.clock
                            .now_secs()
                            .saturating_add(i64::try_from(*retry_after_secs).unwrap_or(60).max(1)),
                    );
                }
                result
            }
            Err(_) => Err(ProviderError::Transient(format!(
                "provider {op_name} timed out after {}ms",
                timeout.as_millis()
            ))),
        }
    }

    pub(in crate::provisioning) fn verify_owned_tunnel_status(
        status: &ProviderTunnelStatus,
        query: &InspectTunnelQuery,
    ) -> Result<(), ProviderError> {
        if status.allocation_tag != query.allocation_tag
            || status.allocation_name != query.allocation_name
            || query
                .tunnel_id
                .as_ref()
                .is_some_and(|id| *id != status.tunnel_id)
        {
            return Err(ProviderError::UnownedResource {
                reason: format!(
                    "provider resource {} does not match expected owner/computer/allocation",
                    status.tunnel_id
                ),
            });
        }
        Ok(())
    }

    pub(in crate::provisioning) fn merge_unique_dns_ids(
        target: &mut Vec<String>,
        extra: impl IntoIterator<Item = String>,
    ) {
        for id in extra {
            if !target.contains(&id) {
                target.push(id);
            }
        }
    }

    pub(super) fn build_abandoned_create_job(
        binding: &StoredRouteBinding,
        tunnel_id: Option<String>,
        dns_record_ids: Vec<String>,
        note: &str,
        now: i64,
    ) -> StoredCleanupJob {
        StoredCleanupJob {
            job_id: format!("cln-{}", Uuid::new_v4().simple()),
            node_id: binding.node_id.clone(),
            owner_user_id: binding.owner_user_id.clone(),
            revision: binding.revision,
            allocation_id: binding.allocation_id.clone(),
            allocation_name: binding.allocation_name.clone(),
            tunnel_id,
            dns_record_ids,
            reason: CleanupReason::AbandonedCreate,
            state: CleanupJobState::DeletingProvider,
            cutoff_at: now,
            attempts: 0,
            next_retry_at: now,
            last_error: Some(note.to_owned()),
            created_at: now,
            updated_at: now,
        }
    }

    /// Inspect provider state when a `provisioning` binding has zero live demand.
    /// Returns `Ok(None)` when `reconcile_provisioning` should proceed with `ensure_tunnel`
    /// (because an owned provider object already exists and must not be orphaned, or fresh
    /// demand arrived during inspection), or `Ok(Some(outcome))` to return early without
    /// creating a new paid object.
    pub(super) async fn reconcile_zero_demand_provisioning(
        &self,
        binding: &StoredRouteBinding,
    ) -> TalosResult<Option<ReconcileOutcome>> {
        let inspect_now = self.clock.now_secs();
        if let Some(until) = self.provider_paused_until() {
            return Ok(Some(ReconcileOutcome::RateLimited {
                node_id: binding.node_id.clone(),
                retry_after_secs: u64::try_from(until.saturating_sub(inspect_now)).unwrap_or(1),
            }));
        }

        let query = InspectTunnelQuery::for_binding(binding);
        match self
            .call_provider(
                "inspect_tunnel",
                self.provisioner.inspect_tunnel(query.clone()),
            )
            .await
        {
            Ok(Some(status)) => {
                if let Err(err) = Self::verify_owned_tunnel_status(&status, &query) {
                    return Ok(Some(ReconcileOutcome::Failed {
                        node_id: binding.node_id.clone(),
                        error: err.to_string(),
                    }));
                }
                Ok(None)
            }
            Ok(None) => {
                let residual_dns = match self
                    .call_provider(
                        "inspect_residual_dns_records",
                        self.provisioner.inspect_residual_dns_records(query),
                    )
                    .await
                {
                    Ok(records) => records,
                    Err(ProviderError::RateLimited { retry_after_secs }) => {
                        let pause_until = self
                            .clock
                            .now_secs()
                            .saturating_add(i64::try_from(retry_after_secs).unwrap_or(60));
                        self.record_provider_pause(pause_until);
                        return Ok(Some(ReconcileOutcome::RateLimited {
                            node_id: binding.node_id.clone(),
                            retry_after_secs,
                        }));
                    }
                    Err(err) => {
                        return Ok(Some(ReconcileOutcome::Failed {
                            node_id: binding.node_id.clone(),
                            error: err.to_string(),
                        }));
                    }
                };

                let lock = self.node_lock(&binding.node_id);
                let _guard = lock.lock().await;
                let check_now = self.clock.now_secs();
                let still_provisioning = self
                    .store
                    .get_route_binding(&binding.node_id)
                    .await?
                    .is_some_and(|current| {
                        current.owner_user_id == binding.owner_user_id
                            && current.revision == binding.revision
                            && current.allocation_id == binding.allocation_id
                            && current.state == RouteBindingState::Provisioning
                    });
                if !still_provisioning {
                    if !residual_dns.is_empty() {
                        let job = Self::build_abandoned_create_job(
                            binding,
                            binding.tunnel_id.clone(),
                            residual_dns,
                            "residual DNS discovered after provisioning was fenced",
                            check_now,
                        );
                        self.store.upsert_abandoned_create_cleanup_job(&job).await?;
                    }
                    return Ok(Some(ReconcileOutcome::NothingPending {
                        node_id: binding.node_id.clone(),
                    }));
                }

                if self.live_demand_count(&binding.node_id) > 0 {
                    return Ok(None);
                }

                if !residual_dns.is_empty() {
                    let job = Self::build_abandoned_create_job(
                        binding,
                        binding.tunnel_id.clone(),
                        residual_dns,
                        "abandoned provisioning left residual DNS records",
                        check_now,
                    );
                    self.store.upsert_abandoned_create_cleanup_job(&job).await?;
                    self.clear_hint(&binding.node_id);
                    return Ok(Some(ReconcileOutcome::Failed {
                        node_id: binding.node_id.clone(),
                        error: "abandoned provisioning left residual DNS records; cleanup enqueued"
                            .to_owned(),
                    }));
                }

                let _ = self
                    .store
                    .complete_cleanup_job_and_retire_binding(
                        "",
                        &binding.node_id,
                        &binding.owner_user_id,
                        binding.revision,
                        check_now,
                    )
                    .await?;
                self.clear_hint(&binding.node_id);
                Ok(Some(ReconcileOutcome::NothingPending {
                    node_id: binding.node_id.clone(),
                }))
            }
            Err(ProviderError::RateLimited { retry_after_secs }) => {
                let pause_until = self
                    .clock
                    .now_secs()
                    .saturating_add(i64::try_from(retry_after_secs).unwrap_or(60));
                self.record_provider_pause(pause_until);
                Ok(Some(ReconcileOutcome::RateLimited {
                    node_id: binding.node_id.clone(),
                    retry_after_secs,
                }))
            }
            Err(err) => Ok(Some(ReconcileOutcome::Failed {
                node_id: binding.node_id.clone(),
                error: err.to_string(),
            })),
        }
    }
}
