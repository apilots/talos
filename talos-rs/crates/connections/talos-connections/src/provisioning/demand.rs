use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, Weak};

use talos_error::{ErrorCode, TalosError, TalosResult};
use tokio::sync::Mutex as AsyncMutex;
use uuid::Uuid;

use super::allocation::deterministic_allocation_name;
use super::provider::{LifecycleClock, TunnelProvisioner};
use super::types::{
    DemandHandle, DemandRequest, ReleaseDemandOutcome, ReleaseDemandRequest, TunnelLifecycleConfig,
    TunnelReadiness,
};
use crate::store::{
    ConnectionsStore, QuotaUsage, ReserveBindingInput, ReserveBindingResult, RouteBindingState,
    StoredRouteBinding,
};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct DemandDedupeKey {
    issuer: String,
    owner_user_id: String,
    device_id: String,
    node_id: String,
    client_request_id: String,
}

#[derive(Clone)]
struct StoredDemandHandle {
    authorization: Option<super::DemandAuthorization>,
    handle_id: String,
    issuer: String,
    owner_user_id: String,
    device_id: String,
    node_id: String,
    client_request_id: String,
    revision: u64,
    allocation_id: String,
    expires_at: i64,
}

impl StoredDemandHandle {
    fn expired(&self, now: i64) -> bool {
        self.expires_at <= now
            || self.authorization.as_ref().is_some_and(|auth| {
                !auth.valid(&self.issuer, &self.owner_user_id, &self.device_id, now)
            })
    }
}

#[derive(Default)]
pub(super) struct DemandState {
    by_id: HashMap<String, StoredDemandHandle>,
    by_dedupe: HashMap<DemandDedupeKey, String>,
    by_node: HashMap<String, HashSet<String>>,
}

impl DemandState {
    fn prune_expired_node(&mut self, node_id: &str, now: i64) {
        let Some(ids) = self.by_node.get(node_id) else {
            return;
        };
        let expired: Vec<String> = ids
            .iter()
            .filter(|id| self.by_id.get(*id).is_none_or(|handle| handle.expired(now)))
            .cloned()
            .collect();
        for id in expired {
            self.remove_by_id(&id);
        }
    }

    fn prune_all_expired(&mut self, now: i64) {
        let expired: Vec<String> = self
            .by_id
            .iter()
            .filter_map(|(id, h)| h.expired(now).then_some(id.clone()))
            .collect();
        for id in expired {
            self.remove_by_id(&id);
        }
    }

    fn insert(&mut self, handle: StoredDemandHandle) {
        let key = DemandDedupeKey {
            issuer: handle.issuer.clone(),
            owner_user_id: handle.owner_user_id.clone(),
            device_id: handle.device_id.clone(),
            node_id: handle.node_id.clone(),
            client_request_id: handle.client_request_id.clone(),
        };
        self.by_node
            .entry(handle.node_id.clone())
            .or_default()
            .insert(handle.handle_id.clone());
        self.by_dedupe.insert(key, handle.handle_id.clone());
        self.by_id.insert(handle.handle_id.clone(), handle);
    }

    fn remove_by_id(&mut self, handle_id: &str) -> Option<StoredDemandHandle> {
        let removed = self.by_id.remove(handle_id)?;
        let key = DemandDedupeKey {
            issuer: removed.issuer.clone(),
            owner_user_id: removed.owner_user_id.clone(),
            device_id: removed.device_id.clone(),
            node_id: removed.node_id.clone(),
            client_request_id: removed.client_request_id.clone(),
        };
        self.by_dedupe.remove(&key);
        if let Some(set) = self.by_node.get_mut(&removed.node_id) {
            set.remove(handle_id);
            if set.is_empty() {
                self.by_node.remove(&removed.node_id);
            }
        }
        Some(removed)
    }

    pub(super) fn clear_node(&mut self, node_id: &str) {
        if let Some(ids) = self.by_node.remove(node_id) {
            for id in ids {
                if let Some(removed) = self.by_id.remove(&id) {
                    let key = DemandDedupeKey {
                        issuer: removed.issuer,
                        owner_user_id: removed.owner_user_id,
                        device_id: removed.device_id,
                        node_id: removed.node_id,
                        client_request_id: removed.client_request_id,
                    };
                    self.by_dedupe.remove(&key);
                }
            }
        }
    }

    fn live_count(&mut self, node_id: &str, now: i64) -> usize {
        self.prune_expired_node(node_id, now);
        self.by_node.get(node_id).map_or(0, HashSet::len)
    }
}

/// Bounded in-memory cache of ephemeral scoped connector credentials keyed by `(node_id, revision)`.
/// Evicted entries are transparently recovered on demand by same-revision provider re-ensure.
pub(super) struct CredentialCache {
    entries: HashMap<(String, u64), (String, i64)>,
    max_entries: usize,
}

impl CredentialCache {
    fn new(max_entries: usize) -> Self {
        Self {
            entries: HashMap::new(),
            max_entries: max_entries.max(1),
        }
    }

    pub(super) fn get(&mut self, node_id: &str, revision: u64, now: i64) -> Option<String> {
        let entry = self.entries.get_mut(&(node_id.to_owned(), revision))?;
        entry.1 = now;
        Some(entry.0.clone())
    }

    pub(super) fn insert(&mut self, node_id: String, revision: u64, secret: String, now: i64) {
        let key = (node_id, revision);
        if !self.entries.contains_key(&key) && self.entries.len() >= self.max_entries {
            if let Some(oldest_key) = self
                .entries
                .iter()
                .min_by_key(|(_, (_, last_used))| *last_used)
                .map(|(k, _)| k.clone())
            {
                self.entries.remove(&oldest_key);
            }
        }
        self.entries.insert(key, (secret, now));
    }

    pub(super) fn remove(&mut self, node_id: &str, revision: u64) {
        self.entries.remove(&(node_id.to_owned(), revision));
    }
}

/// Durable per-Computer Tunnel lifecycle manager.
pub struct ConnectorManager {
    pub(super) dispatch: super::dispatch::Dispatch,
    pub(super) store: ConnectionsStore,
    pub(super) provisioner: Arc<dyn TunnelProvisioner>,
    pub(super) clock: Arc<dyn LifecycleClock>,
    pub(super) config: TunnelLifecycleConfig,
    cleanup_enabled: AtomicBool,
    cleanup_dry_run: AtomicBool,
    provider_paused_until: AtomicI64,
    pub(super) demands: StdMutex<DemandState>,
    pub(super) credentials: StdMutex<CredentialCache>,
    pub(super) scan_cursor: StdMutex<Option<String>>,
    node_locks: StdMutex<HashMap<String, Weak<AsyncMutex<()>>>>,
    pub(super) provider_gates: StdMutex<HashMap<String, Weak<AsyncMutex<()>>>>,
}

impl ConnectorManager {
    pub fn new(
        store: ConnectionsStore,
        provisioner: Arc<dyn TunnelProvisioner>,
        clock: Arc<dyn LifecycleClock>,
        config: TunnelLifecycleConfig,
    ) -> Self {
        let cleanup_enabled = AtomicBool::new(config.cleanup_enabled);
        let cleanup_dry_run = AtomicBool::new(config.cleanup_dry_run);
        let max_creds = config.max_cached_credentials;
        Self {
            dispatch: Default::default(),
            store,
            provisioner,
            clock,
            config,
            cleanup_enabled,
            cleanup_dry_run,
            provider_paused_until: AtomicI64::new(0),
            demands: StdMutex::new(DemandState::default()),
            credentials: StdMutex::new(CredentialCache::new(max_creds)),
            scan_cursor: StdMutex::new(None),
            node_locks: StdMutex::new(HashMap::new()),
            provider_gates: StdMutex::new(HashMap::new()),
        }
    }

    pub fn set_cleanup_mode(&self, enabled: bool, dry_run: bool) {
        self.cleanup_enabled.store(enabled, Ordering::Release);
        self.cleanup_dry_run.store(dry_run, Ordering::Release);
    }

    pub fn cleanup_mode(&self) -> (bool, bool) {
        (
            self.cleanup_enabled.load(Ordering::Acquire),
            self.cleanup_dry_run.load(Ordering::Acquire),
        )
    }

    pub fn provider_paused_until(&self) -> Option<i64> {
        let until = self.provider_paused_until.load(Ordering::Acquire);
        let now = self.clock.now_secs();
        (until > now).then_some(until)
    }

    pub(super) fn record_provider_pause(&self, pause_until: i64) {
        let _ = self
            .provider_paused_until
            .fetch_max(pause_until, Ordering::AcqRel);
    }

    pub async fn quota_usage(&self, owner_user_id: &str) -> TalosResult<QuotaUsage> {
        self.store.count_occupied_slots(owner_user_id).await
    }

    pub fn live_demand_count(&self, node_id: &str) -> usize {
        let now = self.clock.now_secs();
        self.demands
            .lock()
            .expect("demand mutex")
            .live_count(node_id, now)
    }

    /// Read-only readiness summary for Control. Never creates resources or reserves capacity.
    /// Owner-fenced: never discloses another owner's binding.
    pub async fn describe_binding(
        &self,
        owner_user_id: &str,
        node_id: &str,
        host_wakeable: bool,
    ) -> TalosResult<TunnelReadiness> {
        let binding = self.store.get_route_binding(node_id).await?;
        match binding {
            None => Ok(if host_wakeable {
                TunnelReadiness::Wakeable
            } else {
                TunnelReadiness::Unavailable
            }),
            Some(b) if b.state == RouteBindingState::Retired => Ok(if host_wakeable {
                TunnelReadiness::Wakeable
            } else {
                TunnelReadiness::Unavailable
            }),
            Some(b) if b.owner_user_id != owner_user_id => Ok(TunnelReadiness::Unavailable),
            Some(b)
                if b.state == RouteBindingState::Starting
                    && self.store.command_checkpoint(&b).await?.stopped =>
            {
                Ok(TunnelReadiness::Wakeable)
            }
            Some(b) => Ok(self.binding_to_readiness(&b)),
        }
    }

    /// Acquire or coalesce a bounded activation demand handle for an authorized caller.
    /// Persists the durable slot reservation before returning. Never calls the provider inline.
    pub async fn acquire_demand(&self, req: DemandRequest) -> TalosResult<DemandHandle> {
        self.acquire_scoped(req, None).await
    }

    pub(crate) async fn acquire_scoped(
        &self,
        req: DemandRequest,
        authorization: Option<super::DemandAuthorization>,
    ) -> TalosResult<DemandHandle> {
        if req.client_request_id.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Demand requires a non-empty client request ID.",
            ));
        }
        if !req.host_lease_live {
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Computer does not have a live Host lease for Tunnel activation.",
            ));
        }

        let lock = self.node_lock(&req.node_id);
        let _guard = lock.lock().await;
        let now = self.clock.now_secs();
        if let Some(auth) = &authorization {
            auth.check(&req, now)?;
        }
        let ttl = req
            .ttl_secs
            .unwrap_or(self.config.max_demand_reservation_secs)
            .clamp(1, self.config.max_demand_reservation_secs.max(1));

        let existing_handle = {
            let mut state = self.demands.lock().expect("demand mutex");
            state.prune_expired_node(&req.node_id, now);

            let key = DemandDedupeKey {
                issuer: req.issuer.clone(),
                owner_user_id: req.owner_user_id.clone(),
                device_id: req.device_id.clone(),
                node_id: req.node_id.clone(),
                client_request_id: req.client_request_id.clone(),
            };
            let existing = state
                .by_dedupe
                .get(&key)
                .and_then(|id| state.by_id.get(id))
                .cloned();
            if existing.is_none() {
                let node_count = state.by_node.get(&req.node_id).map_or(0, HashSet::len);
                if node_count >= self.config.max_demands_per_node
                    || state.by_id.len() >= self.config.max_in_memory_demands
                {
                    state.prune_all_expired(now);
                    let node_count = state.by_node.get(&req.node_id).map_or(0, HashSet::len);
                    if node_count >= self.config.max_demands_per_node
                        || state.by_id.len() >= self.config.max_in_memory_demands
                    {
                        return Err(TalosError::new(
                            ErrorCode::UsageLimitExceeded,
                            "Active demand handle limit exceeded.",
                        ));
                    }
                }
            }
            existing
        };

        if let Some(existing) = existing_handle {
            match (&authorization, &existing.authorization) {
                (None, None) => {}
                (Some(a), Some(b)) if a.matches(b) => {}
                _ => {
                    return Err(TalosError::new(
                        ErrorCode::PermissionDenied,
                        "Demand retry changed its original scope.",
                    ))
                }
            }
            let readiness = self
                .describe_binding(&req.owner_user_id, &req.node_id, true)
                .await?;
            return Ok(DemandHandle {
                handle_id: existing.handle_id,
                node_id: existing.node_id,
                revision: existing.revision,
                allocation_id: existing.allocation_id,
                expires_at: existing.expires_at,
                readiness,
                retry_after_secs: self.config.retry_after_secs,
            });
        }

        let allocation_id = format!("alloc-{}", Uuid::new_v4().simple());
        let reservation = self
            .store
            .reserve_route_binding(ReserveBindingInput {
                node_id: &req.node_id,
                owner_user_id: &req.owner_user_id,
                allocation_id: &allocation_id,
                allocation_name_fn: deterministic_allocation_name,
                deployment_effective_max_slots: self.config.effective_deployment_max_slots(),
                per_owner_max_slots: self.config.per_owner_max_slots,
                now,
            })
            .await?;

        let binding = match reservation {
            ReserveBindingResult::OwnerMismatch => {
                return Err(TalosError::new(
                    ErrorCode::PermissionDenied,
                    "Computer route binding belongs to a different owner.",
                ));
            }
            ReserveBindingResult::NodeRevoked => {
                return Err(TalosError::new(
                    ErrorCode::ResourceNotFound,
                    "Computer registration was revoked.",
                ));
            }
            ReserveBindingResult::QuotaExceeded(_) => {
                return Err(TalosError::new(
                    ErrorCode::UsageLimitExceeded,
                    "Tunnel capacity quota exceeded.",
                ));
            }
            ReserveBindingResult::Reserved(b) => b,
            ReserveBindingResult::Existing(b) => {
                if b.state == RouteBindingState::Draining {
                    let allowed = self
                        .store
                        .mark_route_binding_reopen_requested(
                            &req.owner_user_id,
                            &req.node_id,
                            b.revision,
                            now,
                        )
                        .await?;
                    if !allowed {
                        return Err(TalosError::new(
                            ErrorCode::ResourceNotFound,
                            "Computer Tunnel binding was unlinked and cannot be reopened.",
                        ));
                    }
                }
                b
            }
        };

        let handle_id = format!("dem-{}", Uuid::new_v4().simple());
        let expires_at = now.saturating_add(ttl);
        if let Some(auth) = &authorization {
            auth.check(&req, self.clock.now_secs())?;
        }
        let mut state = self.demands.lock().expect("demand mutex");
        if state.by_id.len() >= self.config.max_in_memory_demands {
            return Err(TalosError::new(
                ErrorCode::UsageLimitExceeded,
                "Active demand handle limit exceeded.",
            ));
        }
        state.insert(StoredDemandHandle {
            authorization,
            handle_id: handle_id.clone(),
            issuer: req.issuer,
            owner_user_id: req.owner_user_id,
            device_id: req.device_id,
            node_id: req.node_id.clone(),
            client_request_id: req.client_request_id,
            revision: binding.revision,
            allocation_id: binding.allocation_id.clone(),
            expires_at,
        });

        drop(state);
        self.dispatch.wake.notify_one();
        let readiness = self.binding_to_readiness(&binding);
        Ok(DemandHandle {
            handle_id,
            node_id: binding.node_id,
            revision: binding.revision,
            allocation_id: binding.allocation_id,
            expires_at,
            readiness,
            retry_after_secs: self.config.retry_after_secs,
        })
    }

    /// Idempotently release a caller's demand handle. Requires matching caller ownership.
    pub async fn release_demand(
        &self,
        req: ReleaseDemandRequest,
    ) -> TalosResult<ReleaseDemandOutcome> {
        self.release_scoped(req, None).await
    }

    pub(crate) async fn release_scoped(
        &self,
        req: ReleaseDemandRequest,
        proof: Option<&str>,
    ) -> TalosResult<ReleaseDemandOutcome> {
        let now = self.clock.now_secs();
        let mut state = self.demands.lock().expect("demand mutex");
        state.prune_expired_node(&req.node_id, now);
        let Some(existing) = state.by_id.get(&req.handle_id) else {
            return Ok(ReleaseDemandOutcome::AlreadyReleased);
        };
        if existing.issuer != req.issuer
            || existing.owner_user_id != req.owner_user_id
            || existing.device_id != req.device_id
            || existing.node_id != req.node_id
            || existing
                .authorization
                .as_ref()
                .is_some_and(|auth| Some(auth.fingerprint()) != proof)
        {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Demand handle belongs to a different caller.",
            ));
        }
        state.remove_by_id(&req.handle_id);
        Ok(ReleaseDemandOutcome::Released)
    }

    pub(super) fn binding_to_readiness(&self, binding: &StoredRouteBinding) -> TunnelReadiness {
        match binding.state {
            RouteBindingState::Provisioning | RouteBindingState::Starting => {
                TunnelReadiness::Starting {
                    revision: binding.revision,
                    allocation_id: binding.allocation_id.clone(),
                    retry_after_secs: self.config.retry_after_secs,
                }
            }
            RouteBindingState::Ready => {
                if binding.disconnected_since.is_some() {
                    return TunnelReadiness::Unavailable;
                }
                match (&binding.hostname, &binding.connector_incarnation) {
                    (Some(hostname), Some(incarnation)) => TunnelReadiness::Ready {
                        revision: binding.revision,
                        allocation_id: binding.allocation_id.clone(),
                        hostname: hostname.clone(),
                        connector_incarnation: incarnation.clone(),
                    },
                    _ => TunnelReadiness::Starting {
                        revision: binding.revision,
                        allocation_id: binding.allocation_id.clone(),
                        retry_after_secs: self.config.retry_after_secs,
                    },
                }
            }
            RouteBindingState::Draining => TunnelReadiness::Draining {
                revision: binding.revision,
                retry_after_secs: self.config.retry_after_secs,
            },
            RouteBindingState::Retired => TunnelReadiness::Unavailable,
        }
    }

    /// Per-Computer async lock backed by weak references so idle nodes retain zero map entries.
    /// Exposed to crate-internal Control callers for serializing grant validation against lifecycle
    /// transitions; `describe_binding` intentionally does not acquire this lock.
    pub(crate) fn node_lock(&self, node_id: &str) -> Arc<AsyncMutex<()>> {
        let mut locks = self.node_locks.lock().expect("node_locks mutex");
        if locks.len() >= 64 {
            locks.retain(|_, weak| weak.strong_count() > 0);
        }
        if let Some(existing) = locks.get(node_id).and_then(Weak::upgrade) {
            return existing;
        }
        let lock = Arc::new(AsyncMutex::new(()));
        locks.insert(node_id.to_owned(), Arc::downgrade(&lock));
        lock
    }
}
