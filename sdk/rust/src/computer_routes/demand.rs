//! Cloudflare Tunnel demand activation, coalescing, and activation handle lifetime.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use talos_types::computer_routes::{
    validate_https_origin, AcquireRouteDemandRequest, PublicForwarderKind,
    ResolveComputerRouteResponse, RouteFailureKind, RouteKind, RouteOperation, RouteReadiness,
    MAX_ROUTE_DESCRIPTOR_CACHE_SECS,
};
use tokio::sync::watch;
use tokio::time::Instant;

use super::discovery::RouteControlClient;
use super::selection::{
    is_closed_without_result, remaining_budget, ActiveAlternateSession, AdmissionOutcome,
    CachedResolve, ComputerConnectionManager, DemandOutcome, InFlightGuard, ResolveCacheKey,
    SelectedRoute,
};
use super::transport::RouteError;

/// RAII demand handle guard that releases the acquired activation demand via
/// `DELETE /v1/computers/{id}/demand/{demandId}` even if the awaiting task is
/// cancelled or aborted mid-handoff. Fenced by the original operation's
/// `lifecycle_generation` so a logout-discarded Cloud token is never sent.
pub(super) struct DemandReleaseGuard {
    demand_id: Mutex<Option<String>>,
    control: RouteControlClient,
    computer_id: String,
    device_key_id: String,
    cloud_token: String,
    lifecycle_rx: watch::Receiver<u64>,
    expected_lifecycle: u64,
}

impl DemandReleaseGuard {
    fn new(
        manager: &ComputerConnectionManager,
        demand_id: String,
        cloud_token: String,
        expected_lifecycle: u64,
    ) -> Self {
        Self {
            demand_id: Mutex::new(Some(demand_id)),
            control: manager.control.clone(),
            computer_id: manager.scope.computer_id.clone(),
            device_key_id: manager.device_key_id.clone(),
            cloud_token,
            lifecycle_rx: manager.subscribe_lifecycle(),
            expected_lifecycle,
        }
    }

    fn is_fenced(&self) -> bool {
        *self.lifecycle_rx.borrow() != self.expected_lifecycle
    }

    fn disarm(&self) -> Option<String> {
        self.demand_id.lock().expect("demand id").take()
    }

    async fn release_now(&self) {
        if self.is_fenced() {
            let _ = self.disarm();
            return;
        }
        let Some(demand_id) = self.disarm() else {
            return;
        };
        let control = self.control.clone();
        let _ = control
            .release_demand(
                &self.cloud_token,
                &self.computer_id,
                &demand_id,
                &self.device_key_id,
                Duration::from_secs(5),
            )
            .await;
    }
}

impl Drop for DemandReleaseGuard {
    fn drop(&mut self) {
        if self.is_fenced() {
            let _ = self.disarm();
            return;
        }
        let Some(demand_id) = self.disarm() else {
            return;
        };
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let control = self.control.clone();
            let cloud_token = self.cloud_token.clone();
            let computer_id = self.computer_id.clone();
            let device_key_id = self.device_key_id.clone();
            let lifecycle_rx = self.lifecycle_rx.clone();
            let expected_lifecycle = self.expected_lifecycle;
            handle.spawn(async move {
                if *lifecycle_rx.borrow() != expected_lifecycle {
                    return;
                }
                let _ = control
                    .release_demand(
                        &cloud_token,
                        &computer_id,
                        &demand_id,
                        &device_key_id,
                        Duration::from_secs(5),
                    )
                    .await;
            });
        }
    }
}

async fn release_shared_demand(guard: Option<Arc<DemandReleaseGuard>>) {
    if let Some(guard) = guard {
        if let Ok(owned) = Arc::try_unwrap(guard) {
            owned.release_now().await;
        }
    }
}

async fn await_coalesced_wake(
    mut rx: watch::Receiver<Option<Result<DemandOutcome, RouteError>>>,
    deadline: Instant,
) -> Result<Option<DemandOutcome>, RouteError> {
    let remaining = remaining_budget(deadline)?;
    tokio::time::timeout(remaining, async {
        loop {
            if let Some(value) = rx.borrow().clone() {
                return value.map(Some);
            }
            if rx.changed().await.is_err() {
                // Leader task was cancelled before publishing wake readiness.
                return Ok(None);
            }
        }
    })
    .await
    .map_err(|_| {
        RouteError::new(
            RouteFailureKind::ReachabilityTimeout,
            "Coalesced route operation exceeded deadline.",
        )
    })?
}

impl ComputerConnectionManager {
    pub(super) async fn select_cloudflare_tunnel(
        &self,
        resolved: &ResolveComputerRouteResponse,
        operation: RouteOperation,
        target_session_id: &str,
        lifecycle_gen: u64,
        network_gen: u64,
        deadline: Instant,
    ) -> Result<SelectedRoute, RouteError> {
        let mut active_resolved = resolved.clone();
        let mut reopen_attempted = false;

        loop {
            let mut demand_guard: Option<Arc<DemandReleaseGuard>> = None;

            match active_resolved.public_forwarder.readiness {
                RouteReadiness::Ready => {}
                RouteReadiness::Wakeable | RouteReadiness::Starting | RouteReadiness::Draining => {
                    let (leader_resolved, guard) = self
                        .activate_tunnel_demand_coalesced(
                            operation,
                            target_session_id,
                            lifecycle_gen,
                            network_gen,
                            deadline,
                        )
                        .await?;
                    demand_guard = Some(guard);
                    active_resolved = match leader_resolved {
                        Some(resolved) => resolved,
                        None => {
                            match self
                                .resolve_scoped_after_wake(
                                    target_session_id,
                                    operation,
                                    lifecycle_gen,
                                    deadline,
                                )
                                .await
                            {
                                Ok(resolved) => resolved,
                                Err(err) => {
                                    release_shared_demand(demand_guard).await;
                                    return Err(err);
                                }
                            }
                        }
                    };
                }
                RouteReadiness::Unavailable => {
                    return Err(RouteError::new(
                        RouteFailureKind::LeaseUnavailableOrExpired,
                        "Cloudflare Tunnel is unavailable.",
                    )
                    .with_route_kind(RouteKind::Tunnel));
                }
            }

            let result = self
                .open_tunnel_session_from_resolved(
                    &active_resolved,
                    operation,
                    target_session_id,
                    lifecycle_gen,
                    network_gen,
                    deadline,
                )
                .await;

            release_shared_demand(demand_guard).await;

            match result {
                Ok(session) => return Ok(SelectedRoute::Alternate(session)),
                Err(err) if err.is_route_draining() && !reopen_attempted => {
                    reopen_attempted = true;
                    self.ensure_active(lifecycle_gen)?;
                    self.invalidate_tunnel_descriptor_cache(target_session_id);
                    if let Some(delay_ms) = err.retry_after_ms.filter(|&ms| ms > 0) {
                        let capped = Duration::from_millis(delay_ms.min(2_000));
                        let budget = remaining_budget(deadline)?;
                        tokio::time::sleep(capped.min(budget)).await;
                        self.ensure_active(lifecycle_gen)?;
                    }
                    let fresh = self
                        .execute_resolve(
                            target_session_id,
                            vec![operation],
                            None,
                            lifecycle_gen,
                            deadline,
                        )
                        .await?;
                    if fresh.public_forwarder.provider != PublicForwarderKind::Cloudflare {
                        return Err(RouteError::new(
                            RouteFailureKind::ConflictingRouteMode,
                            "Resolved public forwarder conflicts with negotiated Cloudflare mode.",
                        )
                        .with_route_kind(RouteKind::Tunnel));
                    }
                    active_resolved = fresh;
                }
                Err(err) => return Err(err),
            }
        }
    }

    async fn resolve_scoped_after_wake(
        &self,
        target_session_id: &str,
        operation: RouteOperation,
        lifecycle_gen: u64,
        deadline: Instant,
    ) -> Result<ResolveComputerRouteResponse, RouteError> {
        let resolved = self
            .resolve_coalesced(
                target_session_id,
                vec![operation],
                None,
                lifecycle_gen,
                self.network_generation(),
                deadline,
            )
            .await?;
        if resolved.public_forwarder.provider != PublicForwarderKind::Cloudflare {
            return Err(RouteError::new(
                RouteFailureKind::ConflictingRouteMode,
                "Resolved public forwarder conflicts with negotiated Cloudflare mode.",
            )
            .with_route_kind(RouteKind::Tunnel));
        }
        if resolved.public_forwarder.readiness != RouteReadiness::Ready {
            return Err(RouteError::new(
                RouteFailureKind::LeaseUnavailableOrExpired,
                "Cloudflare Tunnel did not remain ready for scoped route resolution.",
            )
            .with_route_kind(RouteKind::Tunnel));
        }
        Ok(resolved)
    }

    fn invalidate_tunnel_descriptor_cache(&self, target_session_id: &str) {
        let mut state = self.state.lock().expect("manager state");
        state
            .resolve_cache
            .retain(|k, _| k.target_session_id != target_session_id);
        state.session_cache.retain(|k, _| {
            !(k.route_kind == RouteKind::Tunnel && k.target_session_id == target_session_id)
        });
    }

    fn publish_wake_readiness_cache(
        &self,
        target_session_id: &str,
        operation: RouteOperation,
        lifecycle_gen: u64,
        network_gen: u64,
        resolved: &ResolveComputerRouteResponse,
    ) {
        let mut state = self.state.lock().expect("manager state");
        // Evict stale non-Ready resolve entries for this session so followers
        // resolve fresh operation-scoped descriptors from Control after wake.
        state.resolve_cache.retain(|k, entry| {
            !(k.target_session_id == target_session_id
                && entry.response.public_forwarder.readiness != RouteReadiness::Ready)
        });
        if self.lifecycle_generation() == lifecycle_gen
            && self.network_generation() == network_gen
            && !self.disposed.load(Ordering::SeqCst)
        {
            let ttl_secs = (resolved.expires_at - self.now_secs())
                .clamp(1, MAX_ROUTE_DESCRIPTOR_CACHE_SECS) as u64;
            let key = ResolveCacheKey {
                device_key_id: self.device_key_id.clone(),
                target_session_id: target_session_id.to_string(),
                operations: vec![operation],
                lan_direct_version: None,
                network_generation: network_gen,
            };
            const MAX_BINDINGS: usize = 256;
            if state.resolve_cache.len() >= MAX_BINDINGS && !state.resolve_cache.contains_key(&key)
            {
                if let Some(oldest) = state
                    .resolve_cache
                    .iter()
                    .min_by_key(|(_, entry)| entry.monotonic_expires_at)
                    .map(|(k, _)| k.clone())
                {
                    state.resolve_cache.remove(&oldest);
                }
            }
            state.resolve_cache.insert(
                key,
                CachedResolve {
                    response: resolved.clone(),
                    monotonic_expires_at: Instant::now() + Duration::from_secs(ttl_secs),
                },
            );
        }
    }

    async fn open_tunnel_session_from_resolved(
        &self,
        resolved: &ResolveComputerRouteResponse,
        operation: RouteOperation,
        target_session_id: &str,
        lifecycle_gen: u64,
        network_gen: u64,
        deadline: Instant,
    ) -> Result<ActiveAlternateSession, RouteError> {
        let descriptor = resolved
            .public_forwarder
            .descriptor
            .as_ref()
            .ok_or_else(|| {
                RouteError::new(
                    RouteFailureKind::LeaseUnavailableOrExpired,
                    "Ready Tunnel state missing endpoint descriptor.",
                )
                .with_route_kind(RouteKind::Tunnel)
            })?;
        if !descriptor.capabilities.contains(&operation) {
            return Err(RouteError::new(
                RouteFailureKind::OperationNotAllowed,
                "Requested operation is not permitted on this restricted Tunnel route.",
            )
            .with_route_kind(RouteKind::Tunnel));
        }
        let origin = descriptor.origin.as_deref().ok_or_else(|| {
            RouteError::new(
                RouteFailureKind::MalformedDiscovery,
                "Tunnel descriptor missing origin.",
            )
            .with_route_kind(RouteKind::Tunnel)
        })?;
        validate_https_origin(origin, RouteKind::Tunnel)?;

        if let Some(warm) = self.find_warm_session_for_binding(
            RouteKind::Tunnel,
            target_session_id,
            operation,
            lifecycle_gen,
            network_gen,
            resolved,
            descriptor,
            origin,
        ) {
            return Ok(warm);
        }

        match self
            .admit_alternate_session_coalesced(
                resolved,
                descriptor,
                origin,
                operation,
                target_session_id,
                lifecycle_gen,
                network_gen,
                deadline,
                None,
            )
            .await?
        {
            AdmissionOutcome::Admitted(session) => Ok(*session),
            AdmissionOutcome::FallbackToPublic => Err(RouteError::new(
                RouteFailureKind::LeaseUnavailableOrExpired,
                "Tunnel route admission did not establish a session.",
            )
            .with_route_kind(RouteKind::Tunnel)),
        }
    }

    /// Coalesce cold Tunnel wake readiness across concurrent operations targeting
    /// the same session without sharing one caller's operation-scoped descriptor.
    /// If the current wake leader is cancelled before completion, a surviving
    /// waiter takes over wake leadership instead of failing spuriously.
    async fn activate_tunnel_demand_coalesced(
        &self,
        operation: RouteOperation,
        target_session_id: &str,
        lifecycle_gen: u64,
        network_gen: u64,
        deadline: Instant,
    ) -> Result<
        (
            Option<ResolveComputerRouteResponse>,
            Arc<DemandReleaseGuard>,
        ),
        RouteError,
    > {
        let key = target_session_id.to_string();
        loop {
            self.ensure_active(lifecycle_gen)?;
            let leader = {
                let mut state = self.state.lock().expect("manager state");
                if state
                    .in_flight_demands
                    .get(&key)
                    .is_some_and(is_closed_without_result)
                {
                    state.in_flight_demands.remove(&key);
                }
                if let Some(rx) = state.in_flight_demands.get(&key).cloned() {
                    Err(rx)
                } else {
                    let (tx, rx) = watch::channel(None);
                    state.in_flight_demands.insert(key.clone(), rx.clone());
                    Ok((tx, rx))
                }
            };
            let (leader_tx, leader_rx) = match leader {
                Ok(pair) => pair,
                Err(rx) => match await_coalesced_wake(rx, deadline).await? {
                    Some(outcome) => return Ok((None, outcome.demand_guard)),
                    None => {
                        self.ensure_active(lifecycle_gen)?;
                        let _ = remaining_budget(deadline)?;
                        continue;
                    }
                },
            };
            let _guard = InFlightGuard::new(&self.state, key.clone(), leader_rx, |s| {
                &mut s.in_flight_demands
            });

            let result = self
                .execute_tunnel_demand(operation, target_session_id, lifecycle_gen, deadline)
                .await;

            match result {
                Ok((resolved, demand_guard)) => {
                    self.publish_wake_readiness_cache(
                        target_session_id,
                        operation,
                        lifecycle_gen,
                        network_gen,
                        &resolved,
                    );
                    drop(_guard);
                    let outcome = DemandOutcome {
                        demand_guard: demand_guard.clone(),
                    };
                    let _ = leader_tx.send(Some(Ok(outcome)));
                    drop(leader_tx);
                    return Ok((Some(resolved), demand_guard));
                }
                Err(err) => {
                    drop(_guard);
                    let _ = leader_tx.send(Some(Err(err.clone())));
                    drop(leader_tx);
                    return Err(err);
                }
            }
        }
    }

    async fn execute_tunnel_demand(
        &self,
        operation: RouteOperation,
        target_session_id: &str,
        lifecycle_gen: u64,
        deadline: Instant,
    ) -> Result<(ResolveComputerRouteResponse, Arc<DemandReleaseGuard>), RouteError> {
        let token = self.ensure_active(lifecycle_gen)?;
        let demand_deadline = deadline.min(Instant::now() + self.demand_max_wait);
        let demand = self
            .control
            .acquire_demand(
                &token,
                &self.scope.computer_id,
                &AcquireRouteDemandRequest {
                    client_request_id: uuid::Uuid::new_v4().to_string(),
                    device_key_id: self.device_key_id.clone(),
                    target_session_id: target_session_id.to_string(),
                    operations: vec![operation],
                },
                || self.now_secs(),
                remaining_budget(demand_deadline)?,
            )
            .await?;

        let guard = DemandReleaseGuard::new(self, demand.demand_id.clone(), token, lifecycle_gen);
        let mut retry_delay = Duration::from_millis(demand.retry_after_ms.clamp(10, 5_000));

        loop {
            if let Err(err) = self.ensure_active(lifecycle_gen) {
                guard.disarm();
                return Err(err);
            }
            if Instant::now() >= demand_deadline || self.now_secs() >= demand.expires_at {
                guard.release_now().await;
                return Err(RouteError::new(
                    RouteFailureKind::ReachabilityTimeout,
                    "Tunnel activation did not become ready before demand expiry.",
                )
                .with_route_kind(RouteKind::Tunnel));
            }

            tokio::time::sleep(retry_delay.min(remaining_budget(demand_deadline)?)).await;

            if let Err(err) = self.ensure_active(lifecycle_gen) {
                guard.disarm();
                return Err(err);
            }

            let resolved = match self
                .execute_resolve(
                    target_session_id,
                    vec![operation],
                    None,
                    lifecycle_gen,
                    demand_deadline,
                )
                .await
            {
                Ok(r) => r,
                Err(err) => {
                    guard.release_now().await;
                    return Err(err);
                }
            };

            if resolved.public_forwarder.provider != PublicForwarderKind::Cloudflare {
                guard.release_now().await;
                return Err(RouteError::new(
                    RouteFailureKind::ConflictingRouteMode,
                    "Resolved public forwarder conflicts with negotiated Cloudflare mode.",
                )
                .with_route_kind(RouteKind::Tunnel));
            }

            match resolved.public_forwarder.readiness {
                RouteReadiness::Ready => {
                    return Ok((resolved, Arc::new(guard)));
                }
                RouteReadiness::Wakeable | RouteReadiness::Starting | RouteReadiness::Draining => {
                    retry_delay = (retry_delay * 2).min(Duration::from_secs(2));
                }
                RouteReadiness::Unavailable => {
                    guard.release_now().await;
                    return Err(RouteError::new(
                        RouteFailureKind::LeaseUnavailableOrExpired,
                        "Tunnel became unavailable during activation.",
                    )
                    .with_route_kind(RouteKind::Tunnel));
                }
            }
        }
    }
}
