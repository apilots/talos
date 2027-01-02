//! Scoped `ComputerConnectionManager` state, configuration, capability
//! pinning, warm session cache, and network/logout fencing.

mod config;

pub use config::ComputerRouteConfig;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use talos_types::computer_routes::{
    ClientNegotiationPolicy, NegotiatedRouteMode, ResolveComputerRouteResponse,
    RouteEndpointDescriptor, RouteFailureKind, RouteKind, RouteOperation, RouteReadinessRequest,
    RouteReadinessResponse, MAX_DEMAND_RESERVATION_SECS,
};
use tokio::sync::watch;
use tokio::time::Instant;

use super::demand::DemandReleaseGuard;
use super::discovery::{validate_cloud_access_token, validate_control_origin, RouteControlClient};
use super::network::NetworkObserverState;
use super::transport::{
    RemotePlatformAdapter, RemoteRouteTransport, RouteError, HEADER_ROUTE_DRAINING,
};

pub const DEFAULT_COLD_LAN_PROBE_BUDGET: Duration = Duration::from_millis(150);
pub const DEFAULT_LAN_SUPPRESSION_TTL: Duration = Duration::from_secs(30);
pub const DEFAULT_CONTROL_TIMEOUT: Duration = Duration::from_secs(10);
pub const DEFAULT_OPERATION_TIMEOUT: Duration = Duration::from_secs(30);

/// Unique scope key for a shared [`ComputerConnectionManager`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ComputerScopeKey {
    pub issuer: String,
    pub account_id: String,
    pub computer_id: String,
}

/// Verified route selected for a single remote pilot operation.
#[derive(Clone)]
pub(crate) enum SelectedRoute {
    Native {
        control_origin: reqwest::Url,
        computer_id: String,
        cloud_token: String,
        fallback_marker: Option<&'static str>,
        device_key_id: Option<String>,
        lifecycle_generation: u64,
    },
    Alternate(ActiveAlternateSession),
}

/// Scoped Direct or Tunnel session established via challenge + grant + redemption.
#[derive(Clone)]
pub(crate) struct ActiveAlternateSession {
    pub route_kind: RouteKind,
    pub origin: String,
    pub route_id: String,
    pub host_incarnation: String,
    pub authority_epoch: String,
    pub deployment_revision: u64,
    pub binding_revision: u64,
    pub route_session_id: String,
    pub session_token: String,
    pub decision_id: String,
    pub device_key_id: String,
    pub target_session_id: String,
    pub allowed_operations: Vec<RouteOperation>,
    pub expires_at: i64,
    pub monotonic_expires_at: Instant,
    pub lifecycle_generation: u64,
    pub network_generation: u64,
}

impl ActiveAlternateSession {
    pub(super) fn matches_resolved_binding(
        &self,
        resolved: &ResolveComputerRouteResponse,
        descriptor: &RouteEndpointDescriptor,
        origin: &str,
    ) -> bool {
        self.route_id == descriptor.route_id
            && self.binding_revision == descriptor.revision
            && self.deployment_revision == resolved.deployment_revision
            && self.host_incarnation == descriptor.host_incarnation
            && self.authority_epoch == resolved.authority_epoch
            && self.origin == origin
    }

    pub(super) fn matches_cached_resolve(&self, resolved: &ResolveComputerRouteResponse) -> bool {
        let descriptor = match self.route_kind {
            RouteKind::Direct => resolved.direct.as_ref(),
            RouteKind::Tunnel => resolved.public_forwarder.descriptor.as_ref(),
            RouteKind::Native => None,
        };
        descriptor.is_some_and(|desc| {
            desc.kind == self.route_kind
                && desc
                    .origin
                    .as_deref()
                    .is_some_and(|origin| self.matches_resolved_binding(resolved, desc, origin))
        })
    }

    fn matches_binding(&self, other: &Self) -> bool {
        self.route_kind == other.route_kind
            && self.route_id == other.route_id
            && self.binding_revision == other.binding_revision
            && self.deployment_revision == other.deployment_revision
            && self.host_incarnation == other.host_incarnation
            && self.authority_epoch == other.authority_epoch
            && self.origin == other.origin
    }
}

impl std::fmt::Debug for ActiveAlternateSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActiveAlternateSession")
            .field("route_kind", &self.route_kind)
            .field("origin", &self.origin)
            .field("route_id", &self.route_id)
            .field("route_session_id", &self.route_session_id)
            .field("session_token", &"[REDACTED]")
            .field("decision_id", &self.decision_id)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct ResolveCacheKey {
    pub device_key_id: String,
    pub target_session_id: String,
    pub operations: Vec<RouteOperation>,
    pub lan_direct_version: Option<u32>,
    pub network_generation: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct AdmissionKey {
    pub device_key_id: String,
    pub target_session_id: String,
    pub operations: Vec<RouteOperation>,
    pub route_kind: RouteKind,
    pub route_id: String,
    pub deployment_revision: u64,
    pub binding_revision: u64,
    pub host_incarnation: String,
    pub authority_epoch: String,
    pub origin: String,
    pub network_generation: u64,
}

#[derive(Clone)]
pub(super) enum AdmissionOutcome {
    Admitted(Box<ActiveAlternateSession>),
    FallbackToPublic,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct SuppressionKey {
    pub route_id: String,
    pub origin: String,
    pub binding_revision: u64,
    pub network_generation: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct SessionCacheKey {
    pub device_key_id: String,
    pub target_session_id: String,
    pub operations: Vec<RouteOperation>,
    pub route_kind: RouteKind,
    pub origin: String,
    pub deployment_revision: u64,
    pub binding_revision: u64,
    pub host_incarnation: String,
    pub authority_epoch: String,
    pub network_generation: u64,
}

pub(super) struct CachedResolve {
    pub response: ResolveComputerRouteResponse,
    pub monotonic_expires_at: Instant,
}

type CoalescedResolveRx = watch::Receiver<Option<Result<ResolveComputerRouteResponse, RouteError>>>;
type CoalescedAdmissionRx = watch::Receiver<Option<Result<AdmissionOutcome, RouteError>>>;
type CoalescedDemandRx = watch::Receiver<Option<Result<DemandOutcome, RouteError>>>;

#[derive(Clone)]
pub(super) struct DemandOutcome {
    pub demand_guard: Arc<DemandReleaseGuard>,
}

#[derive(Default)]
pub(super) struct ManagerState {
    pub access_token: Option<String>,
    pub negotiated_mode: Option<NegotiatedRouteMode>,
    pub resolve_cache: HashMap<ResolveCacheKey, CachedResolve>,
    pub session_cache: HashMap<SessionCacheKey, ActiveAlternateSession>,
    pub lan_suppression: HashMap<SuppressionKey, Instant>,
    pub in_flight_resolves: HashMap<ResolveCacheKey, CoalescedResolveRx>,
    pub in_flight_admissions: HashMap<AdmissionKey, CoalescedAdmissionRx>,
    pub in_flight_demands: HashMap<String, CoalescedDemandRx>,
}

/// Scoped manager owning route discovery, coalesced LAN Direct selection,
/// Tunnel demand activation lifetime, and logout/network fencing for one
/// `(issuer, account_id, computer_id)`.
pub struct ComputerConnectionManager {
    pub(super) scope: ComputerScopeKey,
    pub(super) device_key_id: String,
    policy: ClientNegotiationPolicy,
    pub(super) cold_lan_probe_budget: Duration,
    pub(super) lan_suppression_ttl: Duration,
    operation_timeout: Duration,
    pub(super) demand_max_wait: Duration,
    pub(crate) control: RouteControlClient,
    pub(crate) transport: Arc<dyn RemoteRouteTransport>,
    pub(crate) platform: Arc<dyn RemotePlatformAdapter>,
    pub(super) state: Mutex<ManagerState>,
    lifecycle_generation: AtomicU64,
    lifecycle_tx: watch::Sender<u64>,
    network_generation: AtomicU64,
    network_tx: watch::Sender<u64>,
    network_observer: NetworkObserverState,
    pub(super) disposed: AtomicBool,
    clock_origin_wall: Duration,
    clock_origin_instant: Instant,
}

impl ComputerConnectionManager {
    pub fn new(
        config: ComputerRouteConfig,
        transport: Arc<dyn RemoteRouteTransport>,
        platform: Arc<dyn RemotePlatformAdapter>,
    ) -> Result<Self, RouteError> {
        if config.issuer.trim().is_empty()
            || config.account_id.trim().is_empty()
            || config.computer_id.trim().is_empty()
            || config.device_key_id.trim().is_empty()
        {
            return Err(RouteError::new(
                RouteFailureKind::MalformedDiscovery,
                "ComputerConnectionManager requires non-empty issuer, accountId, computerId, and deviceKeyId.",
            ));
        }
        let control_origin = validate_control_origin(&config.control_origin)?;
        validate_cloud_access_token(&config.access_token)?;

        let (lifecycle_tx, _) = watch::channel(1u64);
        let (network_tx, _) = watch::channel(1u64);
        // Keep subsecond precision until after adding monotonic elapsed time.
        let clock_origin_instant = Instant::now();
        let clock_origin_wall = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let capped_suppression = config.lan_suppression_ttl.min(DEFAULT_LAN_SUPPRESSION_TTL);

        Ok(Self {
            scope: config.scope_key(),
            device_key_id: config.device_key_id,
            policy: config.negotiation_policy,
            cold_lan_probe_budget: config.cold_lan_probe_budget,
            lan_suppression_ttl: capped_suppression,
            operation_timeout: config.operation_timeout,
            demand_max_wait: config
                .demand_max_wait
                .min(Duration::from_secs(MAX_DEMAND_RESERVATION_SECS as u64)),
            control: RouteControlClient::new(
                control_origin,
                transport.clone(),
                config.control_timeout,
                platform.clone(),
            ),
            transport,
            platform,
            state: Mutex::new(ManagerState {
                access_token: Some(config.access_token),
                ..Default::default()
            }),
            lifecycle_generation: AtomicU64::new(1),
            lifecycle_tx,
            network_generation: AtomicU64::new(1),
            network_tx,
            network_observer: config.network_observer.into_runtime(),
            disposed: AtomicBool::new(false),
            clock_origin_wall,
            clock_origin_instant,
        })
    }

    pub fn scope(&self) -> &ComputerScopeKey {
        &self.scope
    }

    pub fn device_key_id(&self) -> &str {
        &self.device_key_id
    }

    pub fn operation_timeout(&self) -> Duration {
        self.operation_timeout
    }

    pub fn lifecycle_generation(&self) -> u64 {
        self.lifecycle_generation.load(Ordering::SeqCst)
    }

    pub fn network_generation(&self) -> u64 {
        self.network_generation.load(Ordering::SeqCst)
    }

    pub fn network_changes_observable(&self) -> bool {
        self.network_observer.is_observable()
    }

    /// Poll the configured network observer and invalidate Direct routes when
    /// OS network interfaces or external network generations changed (or when
    /// observation became unavailable).
    pub fn refresh_network_state(&self) -> bool {
        if self.network_observer.poll_changed() {
            self.on_network_change();
            true
        } else {
            false
        }
    }

    pub(crate) fn has_network_watcher(&self) -> bool {
        self.network_observer.has_watcher_sources()
    }

    pub(crate) fn has_snapshot_probe(&self) -> bool {
        self.network_observer.has_snapshot_probe()
    }

    pub(crate) fn network_poll_interval(&self) -> Option<Duration> {
        self.network_observer.poll_interval()
    }

    pub(crate) fn clone_external_network_watch(&self) -> Option<watch::Receiver<u64>> {
        self.network_observer.clone_watch()
    }

    pub fn subscribe_lifecycle(&self) -> watch::Receiver<u64> {
        self.lifecycle_tx.subscribe()
    }

    pub fn subscribe_network(&self) -> watch::Receiver<u64> {
        self.network_tx.subscribe()
    }

    pub fn now_secs(&self) -> i64 {
        (self.clock_origin_wall + self.clock_origin_instant.elapsed()).as_secs() as i64
    }

    pub fn negotiated_mode(&self) -> Option<NegotiatedRouteMode> {
        self.state
            .lock()
            .expect("manager state")
            .negotiated_mode
            .clone()
    }

    /// Fence all in-flight work, clear credentials and caches, and terminate
    /// active streams on logout, account change, device removal, or disposal.
    pub fn on_logout(&self) {
        self.disposed.store(true, Ordering::SeqCst);
        let next_gen = self.lifecycle_generation.fetch_add(1, Ordering::SeqCst) + 1;
        {
            let mut state = self.state.lock().expect("manager state");
            state.access_token = None;
            state.resolve_cache.clear();
            state.session_cache.clear();
            state.lan_suppression.clear();
            state.in_flight_resolves.clear();
            state.in_flight_admissions.clear();
            state.in_flight_demands.clear();
        }
        self.lifecycle_tx.send_replace(next_gen);
    }

    /// Fence in-flight work and clear cached routes/sessions on device removal or target change.
    pub fn on_device_or_target_changed(&self) {
        self.on_logout();
    }

    /// Discard stale Direct bindings, reset reachability suppression, and fence
    /// active Direct streams on network/VPN/DNS/permission/wake changes.
    /// Healthy in-flight public streams are preserved.
    pub fn on_network_change(&self) {
        let next_net = self.network_generation.fetch_add(1, Ordering::SeqCst) + 1;
        {
            let mut state = self.state.lock().expect("manager state");
            state.resolve_cache.clear();
            state.lan_suppression.clear();
            state.in_flight_resolves.clear();
            state
                .in_flight_admissions
                .retain(|k, _| k.route_kind != RouteKind::Direct);
            state
                .session_cache
                .retain(|_, session| session.route_kind != RouteKind::Direct);
        }
        self.network_tx.send_replace(next_net);
    }

    /// Discard a cached Direct session after a definite transport loss before dispatch.
    pub(crate) fn invalidate_direct_binding(&self, session: &ActiveAlternateSession) {
        if session.route_kind != RouteKind::Direct {
            return;
        }
        let mut state = self.state.lock().expect("manager state");
        state.session_cache.retain(|_, cached| {
            !(cached.route_kind == RouteKind::Direct
                && cached.route_id == session.route_id
                && cached.binding_revision == session.binding_revision)
        });
        state.lan_suppression.insert(
            SuppressionKey {
                route_id: session.route_id.clone(),
                origin: session.origin.clone(),
                binding_revision: session.binding_revision,
                network_generation: session.network_generation,
            },
            Instant::now() + self.lan_suppression_ttl,
        );
    }

    /// Invalidate a stale cached Alternate session after an HTTP rejection or
    /// explicit route draining response. Never replays or falls back; affects
    /// future route selection only.
    pub(crate) fn observe_alternate_http_response(
        &self,
        route: &SelectedRoute,
        status: u16,
        route_draining: bool,
    ) -> bool {
        if !route_draining && !matches!(status, 401 | 403 | 410 | 503) {
            return false;
        }
        let SelectedRoute::Alternate(session) = route else {
            return false;
        };
        self.invalidate_stale_alternate_session(session, route_draining);
        true
    }

    /// Inspect a `reqwest::Response` for Alternate session staleness or
    /// explicit route draining without consuming its body.
    pub(crate) fn observe_alternate_reqwest_response(
        &self,
        route: &SelectedRoute,
        response: &reqwest::Response,
    ) -> bool {
        let route_draining = response
            .headers()
            .get_all(HEADER_ROUTE_DRAINING)
            .iter()
            .any(|value| value.to_str().is_ok_and(|raw| raw.trim() == "1"));
        self.observe_alternate_http_response(route, response.status().as_u16(), route_draining)
    }

    /// Evict only the issuing Alternate session (`route_session_id` +
    /// `session_token`) so a concurrent replacement is preserved, and clear any
    /// matching cached stale resolve descriptor unless a live replacement for
    /// the same scope and binding is already cached.
    pub(crate) fn invalidate_stale_alternate_session(
        &self,
        session: &ActiveAlternateSession,
        route_draining: bool,
    ) {
        let now_instant = Instant::now();
        let now_wall = self.now_secs();
        let mut state = self.state.lock().expect("manager state");
        let before = state.session_cache.len();
        state.session_cache.retain(|_, cached| {
            !(cached.route_session_id == session.route_session_id
                && cached.session_token == session.session_token)
        });
        let removed_session = state.session_cache.len() != before;
        let has_live_replacement = !removed_session
            && state.session_cache.values().any(|cached| {
                cached.monotonic_expires_at > now_instant
                    && cached.expires_at > now_wall
                    && cached.lifecycle_generation == session.lifecycle_generation
                    && cached.device_key_id == session.device_key_id
                    && cached.target_session_id == session.target_session_id
                    && cached.matches_binding(session)
                    && session
                        .allowed_operations
                        .iter()
                        .all(|op| cached.allowed_operations.contains(op))
                    && (session.route_kind != RouteKind::Direct
                        || cached.network_generation == session.network_generation)
            });
        if route_draining || removed_session || !has_live_replacement {
            state.resolve_cache.retain(|key, entry| {
                !(key.device_key_id == session.device_key_id
                    && (session.route_kind != RouteKind::Direct
                        || key.network_generation == session.network_generation)
                    && session.matches_cached_resolve(&entry.response))
            });
        }
    }

    pub(crate) fn ensure_active(&self, expected_lifecycle: u64) -> Result<String, RouteError> {
        if self.disposed.load(Ordering::SeqCst)
            || self.lifecycle_generation.load(Ordering::SeqCst) != expected_lifecycle
        {
            return Err(RouteError::new(
                RouteFailureKind::AccessRevoked,
                "Computer connection was fenced by logout, device removal, or target change.",
            ));
        }
        let token = self
            .state
            .lock()
            .expect("manager state")
            .access_token
            .clone()
            .ok_or_else(|| {
                RouteError::new(
                    RouteFailureKind::Unauthenticated,
                    "No active Cloud access token is available.",
                )
            })?;
        validate_cloud_access_token(&token)?;
        Ok(token)
    }

    /// Explicitly discover (or re-verify) Connections capabilities without provisioning.
    pub async fn discover_capabilities(&self) -> Result<NegotiatedRouteMode, RouteError> {
        let lifecycle_gen = self.lifecycle_generation();
        let _ = self.ensure_active(lifecycle_gen)?;
        let pinned = self.negotiated_mode();
        let mode = self
            .control
            .discover_capabilities(&self.policy, pinned.as_ref(), self.operation_timeout)
            .await?;
        self.ensure_active(lifecycle_gen)?;
        self.state.lock().expect("manager state").negotiated_mode = Some(mode.clone());
        Ok(mode)
    }

    /// Policy-filtered directory readiness (`POST /v1/connections/route-readiness`).
    /// Never probes LAN or provisions Tunnels.
    pub async fn fetch_route_readiness(
        &self,
        computer_ids: Vec<String>,
    ) -> Result<RouteReadinessResponse, RouteError> {
        let lifecycle_gen = self.lifecycle_generation();
        let mode = self.ensure_discovered(lifecycle_gen).await?;
        let token = self.ensure_active(lifecycle_gen)?;
        let lan_direct_version = match mode {
            NegotiatedRouteMode::RouteAware {
                lan_direct_version, ..
            } => lan_direct_version,
            _ => {
                return Err(RouteError::new(
                    RouteFailureKind::UpgradeRequired,
                    "route-readiness requires negotiated computerRoutes v1.",
                ));
            }
        };
        let response = self
            .control
            .route_readiness(
                &token,
                &RouteReadinessRequest {
                    computer_ids,
                    lan_direct_version,
                },
                self.operation_timeout,
            )
            .await?;
        self.ensure_active(lifecycle_gen)?;
        Ok(response)
    }

    /// Select and authorize a route for one targeted pilot operation.
    pub(super) async fn select_route(
        &self,
        operation: RouteOperation,
        target_session_id: &str,
        deadline: Instant,
    ) -> Result<SelectedRoute, RouteError> {
        self.select_route_inner(operation, target_session_id, deadline, false)
            .await
    }

    /// Reauthorize on the single configured public path after a definite Direct
    /// transport loss before dispatch.
    pub(crate) async fn select_public_route_only(
        &self,
        operation: RouteOperation,
        target_session_id: &str,
        deadline: Instant,
    ) -> Result<SelectedRoute, RouteError> {
        self.select_route_inner(operation, target_session_id, deadline, true)
            .await
    }

    async fn select_route_inner(
        &self,
        operation: RouteOperation,
        target_session_id: &str,
        deadline: Instant,
        skip_direct: bool,
    ) -> Result<SelectedRoute, RouteError> {
        if target_session_id.trim().is_empty() {
            return Err(RouteError::new(
                RouteFailureKind::MalformedDiscovery,
                "Target session ID must not be empty.",
            ));
        }
        self.refresh_network_state();
        let lifecycle_gen = self.lifecycle_generation();
        let network_gen = self.network_generation();
        let cloud_token = self.ensure_active(lifecycle_gen)?;
        let mode = self.ensure_discovered(lifecycle_gen).await?;

        match mode {
            NegotiatedRouteMode::LegacyNative => Ok(SelectedRoute::Native {
                control_origin: self.control.control_origin().clone(),
                computer_id: self.scope.computer_id.clone(),
                cloud_token,
                fallback_marker: None,
                device_key_id: None,
                lifecycle_generation: lifecycle_gen,
            }),
            NegotiatedRouteMode::Standalone => Err(RouteError::new(
                RouteFailureKind::UpgradeRequired,
                "Standalone gateway mode cannot serve a remote Computer target.",
            )),
            NegotiatedRouteMode::RouteAware {
                public_forwarder,
                lan_direct_version,
                ..
            } => {
                if !skip_direct && lan_direct_version.is_some() {
                    if let Some(warm_direct) = self.find_warm_session(
                        RouteKind::Direct,
                        target_session_id,
                        operation,
                        lifecycle_gen,
                        network_gen,
                    ) {
                        return Ok(SelectedRoute::Alternate(warm_direct));
                    }
                }

                let resolved = self
                    .resolve_coalesced(
                        target_session_id,
                        vec![operation],
                        if skip_direct {
                            None
                        } else {
                            lan_direct_version
                        },
                        lifecycle_gen,
                        network_gen,
                        deadline,
                    )
                    .await?;

                if resolved.public_forwarder.provider != public_forwarder {
                    return Err(RouteError::new(
                        RouteFailureKind::ConflictingRouteMode,
                        "Resolved public forwarder conflicts with negotiated deployment mode.",
                    ));
                }

                if !skip_direct && lan_direct_version.is_some() {
                    if let Some(direct) = resolved.direct.as_ref() {
                        if let Some(route) = self
                            .try_direct_route(
                                &resolved,
                                direct,
                                operation,
                                target_session_id,
                                lifecycle_gen,
                                network_gen,
                                deadline,
                            )
                            .await?
                        {
                            return Ok(route);
                        }
                    }
                }

                self.select_public_forwarder(
                    &resolved,
                    operation,
                    target_session_id,
                    lan_direct_version.is_some(),
                    lifecycle_gen,
                    network_gen,
                    deadline,
                )
                .await
            }
        }
    }

    async fn ensure_discovered(
        &self,
        lifecycle_gen: u64,
    ) -> Result<NegotiatedRouteMode, RouteError> {
        if let Some(mode) = self.negotiated_mode() {
            return Ok(mode);
        }
        let mode = self
            .control
            .discover_capabilities(&self.policy, None, self.operation_timeout)
            .await?;
        self.ensure_active(lifecycle_gen)?;
        let mut state = self.state.lock().expect("manager state");
        if let Some(existing) = &state.negotiated_mode {
            return Ok(existing.clone());
        }
        state.negotiated_mode = Some(mode.clone());
        Ok(mode)
    }

    pub(super) fn find_warm_session(
        &self,
        route_kind: RouteKind,
        target_session_id: &str,
        operation: RouteOperation,
        lifecycle_gen: u64,
        network_gen: u64,
    ) -> Option<ActiveAlternateSession> {
        self.find_warm_session_filtered(
            route_kind,
            target_session_id,
            operation,
            lifecycle_gen,
            network_gen,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn find_warm_session_for_binding(
        &self,
        route_kind: RouteKind,
        target_session_id: &str,
        operation: RouteOperation,
        lifecycle_gen: u64,
        network_gen: u64,
        resolved: &ResolveComputerRouteResponse,
        descriptor: &RouteEndpointDescriptor,
        origin: &str,
    ) -> Option<ActiveAlternateSession> {
        self.find_warm_session_filtered(
            route_kind,
            target_session_id,
            operation,
            lifecycle_gen,
            network_gen,
            Some((resolved, descriptor, origin)),
        )
    }

    fn find_warm_session_filtered(
        &self,
        route_kind: RouteKind,
        target_session_id: &str,
        operation: RouteOperation,
        lifecycle_gen: u64,
        network_gen: u64,
        binding: Option<(
            &ResolveComputerRouteResponse,
            &RouteEndpointDescriptor,
            &str,
        )>,
    ) -> Option<ActiveAlternateSession> {
        if route_kind == RouteKind::Direct && !self.network_changes_observable() {
            return None;
        }
        let now_instant = Instant::now();
        let now_wall = self.now_secs();
        let mut state = self.state.lock().expect("manager state");
        state
            .session_cache
            .retain(|_, s| s.monotonic_expires_at > now_instant && s.expires_at > now_wall);
        state
            .session_cache
            .values()
            .find(|s| {
                s.route_kind == route_kind
                    && s.device_key_id == self.device_key_id
                    && s.target_session_id == target_session_id
                    && s.allowed_operations.contains(&operation)
                    && s.lifecycle_generation == lifecycle_gen
                    && (route_kind != RouteKind::Direct || s.network_generation == network_gen)
                    && binding.is_none_or(|(resolved, descriptor, origin)| {
                        s.matches_resolved_binding(resolved, descriptor, origin)
                    })
            })
            .cloned()
    }

    pub(super) fn is_lan_suppressed(&self, key: &SuppressionKey) -> bool {
        if !self.network_changes_observable() {
            return false;
        }
        let mut state = self.state.lock().expect("manager state");
        let now = Instant::now();
        state.lan_suppression.retain(|_, until| *until > now);
        state.lan_suppression.contains_key(key)
    }

    pub(super) fn record_lan_suppression(&self, key: SuppressionKey) {
        if !self.network_changes_observable() {
            return;
        }
        let mut state = self.state.lock().expect("manager state");
        state
            .lan_suppression
            .insert(key, Instant::now() + self.lan_suppression_ttl);
    }
}

type SelectFlightMap<K, V> =
    fn(&mut ManagerState) -> &mut HashMap<K, watch::Receiver<Option<Result<V, RouteError>>>>;

/// Scoped RAII guard preventing map poisoning if a coalesced leader task is cancelled.
/// Uses `same_channel` so it never evicts a newer attempt inserted under the same key.
pub(super) struct InFlightGuard<'a, K: Eq + std::hash::Hash + Clone, V> {
    state: &'a Mutex<ManagerState>,
    key: K,
    rx: watch::Receiver<Option<Result<V, RouteError>>>,
    select_map: SelectFlightMap<K, V>,
}

impl<'a, K: Eq + std::hash::Hash + Clone, V> InFlightGuard<'a, K, V> {
    pub(super) fn new(
        state: &'a Mutex<ManagerState>,
        key: K,
        rx: watch::Receiver<Option<Result<V, RouteError>>>,
        select_map: SelectFlightMap<K, V>,
    ) -> Self {
        Self {
            state,
            key,
            rx,
            select_map,
        }
    }
}

impl<K: Eq + std::hash::Hash + Clone, V> Drop for InFlightGuard<'_, K, V> {
    fn drop(&mut self) {
        if let Ok(mut state) = self.state.lock() {
            let map = (self.select_map)(&mut state);
            if map
                .get(&self.key)
                .is_some_and(|existing| existing.same_channel(&self.rx))
            {
                map.remove(&self.key);
            }
        }
    }
}

/// Returns true if a coalesced watch receiver's leader was dropped before publishing a result.
pub(super) fn is_closed_without_result<V>(
    rx: &watch::Receiver<Option<Result<V, RouteError>>>,
) -> bool {
    rx.borrow().is_none() && rx.has_changed().is_err()
}

pub(super) async fn await_coalesced<T: Clone>(
    mut rx: watch::Receiver<Option<Result<T, RouteError>>>,
    deadline: Instant,
) -> Result<T, RouteError> {
    let remaining = remaining_budget(deadline)?;
    tokio::time::timeout(remaining, async {
        loop {
            if let Some(value) = rx.borrow().clone() {
                return value;
            }
            if rx.changed().await.is_err() {
                return Err(RouteError::new(
                    RouteFailureKind::TransportLostBeforeDispatch,
                    "Coalesced route operation cancelled before completion.",
                ));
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

pub(crate) fn remaining_budget(deadline: Instant) -> Result<Duration, RouteError> {
    let now = Instant::now();
    if now >= deadline {
        return Err(RouteError::new(
            RouteFailureKind::ReachabilityTimeout,
            "Operation deadline exceeded.",
        ));
    }
    Ok(deadline - now)
}
