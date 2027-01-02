//! The database is the work queue. A coalesced notification only shortens the
//! wait for a scan. Failed or cancelled calls never consume the durable intent.
use super::{ConnectorManager, ProviderError, ReconcileOutcome};
use crate::{control::GrantAuthority, store::RouteBindingState, ConnectionsDirectory};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
use talos_error::TalosResult;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

const HINT_TTL_SECS: i64 = 30;

#[derive(Clone, Copy)]
struct HintEntry {
    revision: u64,
    expires_at: i64,
}

#[derive(Default)]
pub(super) struct Dispatch {
    pub(super) wake: Notify,
    pub(super) authority: OnceLock<GrantAuthority>,
    hints: Mutex<HashMap<String, HintEntry>>,
    calls: Mutex<(i64, u32, u32)>,
}

impl ConnectorManager {
    pub(crate) fn start_dispatch(
        self: &Arc<Self>,
        directory: Arc<ConnectionsDirectory>,
        authority: GrantAuthority,
        shutdown: CancellationToken,
    ) {
        if !self.provisioner.managed_dispatch() || self.dispatch.authority.set(authority).is_err() {
            return;
        }
        let mgr = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut cursor = None;
            while let Some(m) = mgr.upgrade() {
                let cycle = async {
                    if m.provider_paused_until().is_none() {
                        if let Err(err) = m.repair_page(&directory, &mut cursor).await {
                            talos_logging::report_error(&err);
                        }
                    }
                    tokio::select! {
                        _ = m.dispatch.wake.notified() => tokio::time::sleep(Duration::from_millis(100)).await,
                        _ = tokio::time::sleep(Duration::from_secs(5)) => {}
                    }
                };
                tokio::select! { biased; _ = shutdown.cancelled() => return, _ = cycle => {} }
            }
        });
    }

    async fn repair_page(
        &self,
        directory: &ConnectionsDirectory,
        cursor: &mut Option<String>,
    ) -> TalosResult<()> {
        let limit = self.config.scan_page_limit.clamp(1, 256);
        let page = self
            .store
            .list_route_bindings_page(cursor.as_deref(), limit)
            .await?;

        let mut work = 0;
        for b in &page {
            *cursor = Some(b.node_id.clone());
            if b.state == RouteBindingState::Starting
                && self.live_demand_count(&b.node_id) > 0
                && self.store.command_checkpoint(b).await?.stopped
            {
                self.resume_retained(b).await?;
                work += 1;
            } else if b.state == RouteBindingState::Provisioning {
                if let ReconcileOutcome::Provisioned { revision, .. } =
                    self.reconcile_provisioning(&b.node_id).await?
                {
                    self.hint(&b.node_id, revision);
                }
                work += 1;
            } else if b.state == RouteBindingState::Draining {
                if directory
                    .live_lease_snapshot(&b.node_id, &b.owner_user_id)
                    .await
                    .is_some()
                {
                    self.hint(&b.node_id, b.revision.saturating_add(1));
                } else {
                    self.clear_hint(&b.node_id);
                }
            }
            if work >= self.config.scan_job_budget.clamp(1, 32) {
                break;
            }
        }
        if page.is_empty()
            || (page.len() < limit && page.last().map(|b| &b.node_id) == cursor.as_ref())
        {
            *cursor = None;
        }
        self.prune_expired_hints();
        self.scan_with_directory(directory).await?;
        let result = self
            .process_cleanup_jobs(self.config.scan_job_budget.clamp(1, 32))
            .await?;
        if !result.reopened_nodes.is_empty() {
            self.dispatch.wake.notify_one();
        }
        Ok(())
    }

    pub(crate) async fn finish_retained_stop(
        &self,
        b: &crate::store::StoredRouteBinding,
    ) -> TalosResult<bool> {
        if !self.provisioner.managed_dispatch() || !self.provisioner.retain_stopped() {
            return Ok(false);
        }
        let stopped = self.store.retain_stopped(b, self.clock.now_secs()).await?;
        if stopped {
            self.clear_hint(&b.node_id);
            self.dispatch.wake.notify_one();
        }
        Ok(stopped)
    }

    async fn resume_retained(&self, b: &crate::store::StoredRouteBinding) -> TalosResult<()> {
        let gate = self.provider_gate(&b.node_id);
        let _provider = gate.lock().await;
        // The retained Tunnel already occupies a slot. Credential recovery verifies
        // ownership and cannot create resources, even after the deployment lowers its cap.
        if self.live_demand_count(&b.node_id) == 0 {
            return Ok(());
        }
        let query = super::InspectTunnelQuery::for_binding(b);
        let Ok(credential) = self
            .call_provider(
                "recover_credential",
                self.provisioner.recover_credential(query),
            )
            .await
        else {
            return Ok(());
        };
        if Some(&credential.tunnel_id) != b.tunnel_id.as_ref()
            || Some(&credential.hostname) != b.hostname.as_ref()
        {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::Conflict,
                "Retained connector identity changed.",
            ));
        }
        let lock = self.node_lock(&b.node_id);
        let _guard = lock.lock().await;
        let now = self.clock.now_secs();
        if self.live_demand_count(&b.node_id) > 0 && self.store.reactivate_connector(b, now).await?
        {
            self.credentials.lock().expect("credentials").insert(
                b.node_id.clone(),
                b.revision + 1,
                credential.connector_credential,
                now,
            );
            self.hint(&b.node_id, b.revision + 1);
        }
        Ok(())
    }

    pub(super) fn hint(&self, node: &str, revision: u64) {
        let cap = self.config.effective_deployment_max_slots();
        if cap == 0 {
            return;
        }
        let now = self.clock.now_secs();
        let mut hints = self.dispatch.hints.lock().expect("connector hints");
        hints.retain(|_, entry| entry.expires_at > now);
        if hints.len() >= cap && !hints.contains_key(node) {
            if let Some(oldest_key) = hints
                .iter()
                .min_by_key(|(_, entry)| entry.expires_at)
                .map(|(k, _)| k.clone())
            {
                hints.remove(&oldest_key);
            }
        }
        if hints.len() < cap || hints.contains_key(node) {
            hints.insert(
                node.into(),
                HintEntry {
                    revision,
                    expires_at: now.saturating_add(HINT_TTL_SECS),
                },
            );
        }
    }

    pub(super) fn clear_hint(&self, node: &str) {
        let now = self.clock.now_secs();
        let mut hints = self.dispatch.hints.lock().expect("connector hints");
        hints.remove(node);
        hints.retain(|_, entry| entry.expires_at > now);
    }

    pub(super) fn prune_expired_hints(&self) {
        let now = self.clock.now_secs();
        self.dispatch
            .hints
            .lock()
            .expect("connector hints")
            .retain(|_, entry| entry.expires_at > now);
    }

    pub(crate) fn take_hint(&self, node: &str) -> Option<u64> {
        let now = self.clock.now_secs();
        let mut hints = self.dispatch.hints.lock().expect("connector hints");
        hints.retain(|_, entry| entry.expires_at > now);
        hints.remove(node).map(|entry| entry.revision)
    }

    // Per-service conservative pilot ceiling, including retries. Leave a
    // separate allowance for cleanup when create/recovery traffic spikes.
    pub(super) fn admit_call(&self, op: &str) -> Result<(), ProviderError> {
        let now = self.clock.now_secs();
        if let Some(until) = self.provider_paused_until() {
            return Err(ProviderError::RateLimited {
                retry_after_secs: until.saturating_sub(now).max(1) as u64,
            });
        }
        let mut calls = self.dispatch.calls.lock().expect("connector budget");
        if now.saturating_sub(calls.0) >= 60 {
            *calls = (now, 0, 0);
        }
        let activation = matches!(op, "ensure_tunnel" | "inventory" | "recover_credential");
        if calls.1 >= 180 || (activation && calls.2 >= 120) {
            return Err(ProviderError::Transient(
                "Connector management budget exhausted.".into(),
            ));
        }
        calls.1 += 1;
        calls.2 += u32::from(activation);
        Ok(())
    }

    pub(super) async fn check_inventory(&self, owner: &str) -> Result<(), ProviderError> {
        let extra = self
            .call_provider("inventory", self.provisioner.untracked_slots())
            .await?;
        let quota = self
            .quota_usage(owner)
            .await
            .map_err(|_| ProviderError::Transient("Cannot read reserved slots.".into()))?;
        // Durable local reservations include the caller and all in-flight creates.
        if quota.occupied_total.saturating_add(extra) > self.config.effective_deployment_max_slots()
            || quota.occupied_owner > self.config.per_owner_max_slots
        {
            return Err(ProviderError::Transient("No spare Tunnel capacity.".into()));
        }
        Ok(())
    }
}
