//! Host-side connector supervisor for feat-075 Computer routes.
//!
//! Coordinates authenticated outbound `route-state` HTTPS pulls, heartbeat hint
//! wakeups, host resume wakeups, restricted listener lifecycle, managed
//! connector reconciliation, Tunnel activity drain gating, stale generation
//! rejection and fail-closed lease enforcement.
//!
//! The concrete HTTP client (`route_host/`) is injected via
//! [`RouteStatePullClient`]; this module owns no raw HTTP or cloud provider
//! management client.

use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use talos_error::TalosResult;
use talos_types::computer_routes::{
    DirectEndpointPublication, HostRouteStateRequest, HostRouteStateResponse, PublicForwarderKind,
    RouteBindingActivity, RouteStateRequestFenceHeaders, RouteStateResponseFenceHeaders,
    MAX_ROUTE_BINDING_ACTIVITIES,
};
use talos_types::ConnectionAuth;
use tokio::sync::{watch, Notify};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::connections_session::ConnectionLeaseUpdate;

mod command_fence;
mod command_fence_exec;
pub mod negotiation;

mod runner;
mod state;

pub use command_fence::FencedTransition;

pub use negotiation::{
    enforce_pinned_mode, is_transient_discovery_error, native_wss_allowed,
    negotiate_and_pin_capabilities, negotiate_same_origin_capabilities, routes_pilot_enabled,
    PinnedCapabilityGuard, PinnedRouteModeSlot, TALOS_CONNECTIONS_ROUTES_PILOT_ENV,
};
pub use state::{
    ActiveAllocationSnapshot, AppliedResponseOutcome, DesiredStateTransition, RejectionReason,
    SupervisorSnapshot,
};

/// Default periodic bounded `route-state` pull interval (matches P9 15 s heartbeat).
pub const DEFAULT_PULL_INTERVAL: Duration = Duration::from_secs(15);
/// Default per-request bounded HTTPS pull timeout (3 s).
pub const DEFAULT_PULL_TIMEOUT: Duration = Duration::from_secs(3);
/// Default initial retry backoff after a transient pull failure.
pub const DEFAULT_RETRY_BACKOFF: Duration = Duration::from_millis(500);
/// Default maximum retry backoff after repeated transient pull failures.
pub const DEFAULT_MAX_RETRY_BACKOFF: Duration = Duration::from_secs(5);
/// Default conservative clock-skew margin applied to lease deadlines.
pub const DEFAULT_CLOCK_UNCERTAINTY: Duration = Duration::from_secs(2);
/// Default upper bound on per-binding activity entries included in `route-state`.
pub const DEFAULT_MAX_REPORTED_ACTIVITIES: usize = MAX_ROUTE_BINDING_ACTIVITIES;

/// Tunable bounds and Host identity metadata for [`ConnectorSupervisor`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectorSupervisorConfig {
    /// Expected deployment-wide public forwarder from startup negotiation.
    pub public_forwarder: PublicForwarderKind,
    /// Stable public verification key published in `route-state`.
    pub host_verification_key: String,
    /// Opaque key reference for `host_verification_key`.
    pub host_key_ref: String,
    /// Whether this Host supports automatic Tunnel recovery after disconnect.
    pub recovery_capable: bool,
    /// Whether the restricted listener should run whenever a live lease exists
    /// (for example when LAN Direct is enabled), even if no Tunnel is desired.
    pub keep_restricted_listener_for_direct: bool,
    /// Periodic pull interval when heartbeat hints are absent or stripped.
    pub pull_interval: Duration,
    /// Per-request bounded timeout for `exchange_route_state`.
    pub pull_timeout: Duration,
    /// Initial backoff after a transient pull error.
    pub retry_backoff: Duration,
    /// Maximum backoff after repeated transient pull errors.
    pub max_retry_backoff: Duration,
    /// Conservative clock uncertainty subtracted from lease expiry checks.
    pub clock_uncertainty: Duration,
    /// Maximum number of `RouteBindingActivity` entries sent per `route-state` request.
    pub max_reported_activities: usize,
    /// Whether the Host advertises and negotiates the v1 Cloudflare connector
    /// command-fence extension on `route-state`. Defaults to `true`.
    pub command_fence_enabled: bool,
    /// When `true` in Cloudflare mode, fail closed if Control omits the negotiated
    /// command-fence protocol header on a Tunnel or Drain command. Defaults to `false`
    /// to preserve Stage 6 pilot backwards compatibility.
    pub require_command_fence: bool,
}

impl ConnectorSupervisorConfig {
    pub fn new(
        public_forwarder: PublicForwarderKind,
        host_verification_key: impl Into<String>,
        host_key_ref: impl Into<String>,
    ) -> Self {
        Self {
            public_forwarder,
            host_verification_key: host_verification_key.into(),
            host_key_ref: host_key_ref.into(),
            recovery_capable: true,
            keep_restricted_listener_for_direct: false,
            pull_interval: DEFAULT_PULL_INTERVAL,
            pull_timeout: DEFAULT_PULL_TIMEOUT,
            retry_backoff: DEFAULT_RETRY_BACKOFF,
            max_retry_backoff: DEFAULT_MAX_RETRY_BACKOFF,
            clock_uncertainty: DEFAULT_CLOCK_UNCERTAINTY,
            max_reported_activities: DEFAULT_MAX_REPORTED_ACTIVITIES,
            command_fence_enabled: true,
            require_command_fence: false,
        }
    }
}

/// Outbound authenticated HTTPS pull/publish transport for `POST /v1/connections/route-state`.
///
/// Injected by the bridge/control HTTP adapter (`route_host/`).
#[async_trait]
pub trait RouteStatePullClient: Send + Sync {
    async fn exchange_route_state(
        &self,
        lease: &ConnectionAuth,
        request: HostRouteStateRequest,
    ) -> TalosResult<HostRouteStateResponse>;

    async fn exchange_route_state_with_fence(
        &self,
        lease: &ConnectionAuth,
        request: HostRouteStateRequest,
        _fence_headers: RouteStateRequestFenceHeaders,
    ) -> TalosResult<(HostRouteStateResponse, RouteStateResponseFenceHeaders)> {
        let response = self.exchange_route_state(lease, request).await?;
        Ok((response, RouteStateResponseFenceHeaders::default()))
    }
}

/// Snapshot of a running restricted Host ingress listener.
///
/// Intentionally redacts private addresses in `Debug` to keep LAN endpoints out of logs.
#[derive(Clone, PartialEq, Eq)]
pub struct RestrictedListenerStatus {
    /// Local target address that a managed connector forwards to (e.g. `https://127.0.0.1:PORT`).
    pub local_target: String,
    /// Optional lease-bound LAN Direct endpoint publication when LAN Direct is enabled and healthy.
    pub direct_endpoint: Option<DirectEndpointPublication>,
}

impl fmt::Debug for RestrictedListenerStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RestrictedListenerStatus")
            .field("local_target", &"[LOCAL_TARGET]")
            .field("direct_endpoint_present", &self.direct_endpoint.is_some())
            .finish()
    }
}

/// Target parameters for a dedicated loopback-only Tunnel restricted listener.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TunnelListenerTarget {
    pub host_incarnation: String,
    pub allocation_id: String,
    pub binding_revision: u64,
    pub origin: String,
    pub lease_expires_at: i64,
}

/// Injected restricted Host ingress listener controller (Direct and local Tunnel target).
#[async_trait]
pub trait RestrictedListenerController: Send + Sync {
    /// Ensure the restricted listener is running for the current incarnation and lease deadline.
    async fn ensure_running(
        &self,
        host_incarnation: &str,
        lease_expires_at: i64,
    ) -> TalosResult<RestrictedListenerStatus>;

    /// Ensure the loopback-only Tunnel restricted listener is bound to the exact
    /// desired allocation, revision and origin. Defaults to `ensure_running` for
    /// single-listener test fakes.
    async fn ensure_tunnel_running(
        &self,
        target: TunnelListenerTarget,
    ) -> TalosResult<RestrictedListenerStatus> {
        self.ensure_running(&target.host_incarnation, target.lease_expires_at)
            .await
    }

    /// Stop only the Tunnel restricted listener without disturbing an active
    /// LAN Direct listener. Defaults to no-op for single-listener test fakes.
    async fn stop_tunnel(&self) -> TalosResult<()> {
        Ok(())
    }

    /// Atomically fence new Tunnel admissions for the exact `(allocation_id, binding_revision)`
    /// under the admission gate lock and return a post-fence activity snapshot if
    /// this listener owns a `HostRouteIngressAuthority`.
    async fn fence_tunnel_admissions(
        &self,
        _allocation_id: &str,
        _binding_revision: u64,
    ) -> TalosResult<Option<RouteBindingActivity>> {
        Ok(None)
    }

    /// Reopen Tunnel admissions for the exact `(allocation_id, binding_revision)`
    /// after an authorized `Resume` command.
    async fn unfence_tunnel_admissions(
        &self,
        _allocation_id: &str,
        _binding_revision: u64,
    ) -> TalosResult<bool> {
        Ok(false)
    }

    /// Read-only authoritative activity snapshot for the exact active Tunnel
    /// binding `(allocation_id, binding_revision)` without fencing admissions.
    async fn tunnel_binding_activity(
        &self,
        _allocation_id: &str,
        _binding_revision: u64,
    ) -> TalosResult<Option<RouteBindingActivity>> {
        Ok(None)
    }

    /// Query current listener status without starting a stopped listener.
    async fn status(&self) -> Option<RestrictedListenerStatus>;

    /// Stop the restricted listener and withdraw any Direct advertisement.
    async fn stop(&self) -> TalosResult<()>;
}

/// Scoped Tunnel target passed to [`ManagedConnectorController::start`].
/// Intentionally redacts `connector_token` in `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub struct ManagedConnectorTarget {
    pub host_incarnation: String,
    pub allocation_id: String,
    pub allocation_generation: u64,
    pub binding_revision: u64,
    pub origin: String,
    pub connector_token: String,
    pub local_target: String,
}

impl fmt::Debug for ManagedConnectorTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ManagedConnectorTarget")
            .field("host_incarnation", &self.host_incarnation)
            .field("allocation_id", &self.allocation_id)
            .field("allocation_generation", &self.allocation_generation)
            .field("binding_revision", &self.binding_revision)
            .field("origin", &self.origin)
            .field("connector_token", &"[REDACTED]")
            .field("local_target", &"[LOCAL_TARGET]")
            .finish()
    }
}

/// Health of a running managed connector instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectorHealth {
    Stopped,
    Starting,
    Ready,
    Failed(String),
}

/// Observed status of the managed connector process or local pilot double.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedConnectorStatus {
    pub allocation_id: String,
    pub allocation_generation: u64,
    pub binding_revision: u64,
    pub health: ConnectorHealth,
}

/// Injected managed connector controller for Tunnel ingress.
#[async_trait]
pub trait ManagedConnectorController: Send + Sync {
    /// Optional wakeup when asynchronous connector health changes between pulls.
    fn health_trigger(&self) -> Option<Arc<Notify>> {
        None
    }

    async fn start(&self, target: ManagedConnectorTarget) -> TalosResult<ManagedConnectorStatus>;
    async fn stop(&self) -> TalosResult<()>;
    async fn status(&self) -> Option<ManagedConnectorStatus>;
}

/// Supplies bounded per-binding pending and active work counts from the Host
/// and receives supervisor authority/lease/wake lifecycle notifications.
///
/// Typically backed by `RemoteSessionRegistry` or `RouteHostHandle`.
pub trait RouteActivitySource: Send + Sync {
    fn binding_activities(&self) -> Vec<RouteBindingActivity>;

    /// Called after a `route-state` response is verified and before readiness
    /// is published, with the lease clipped to the verified response deadline.
    /// Returns `true` iff the registry accepted this authority with a live lease.
    /// Serialized with wake notification. Do not re-enter the supervisor.
    fn on_authority_accepted(
        &self,
        _authority: crate::remote_sessions::HostAuthorityContext,
    ) -> bool {
        true
    }

    /// Returns `true` when the remote session registry has fenced `host_incarnation`
    /// (for example after expiry or wake) and requires a fresh Host incarnation
    /// before accepting further admissions.
    fn requires_fresh_incarnation_for(&self, _host_incarnation: &str) -> bool {
        false
    }

    /// Called immediately on lease loss, lease replacement, or supervisor
    /// shutdown so the session registry cancels all pending/live sessions.
    fn on_lease_invalidated(&self) {}

    /// Called when the Host resumes from suspend so the session registry
    /// cancels pre-suspend sessions and requires fresh reconciliation.
    /// Serialized with authority publication. Do not re-enter the supervisor.
    fn on_wake(&self) {}
}

/// Default activity source reporting zero pending or active remote sessions.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopRouteActivitySource;

impl RouteActivitySource for NoopRouteActivitySource {
    fn binding_activities(&self) -> Vec<RouteBindingActivity> {
        Vec::new()
    }
}

/// Monotonic and wall clock source used for bounded timeouts and fail-closed lease checks.
pub trait SupervisorClock: Send + Sync {
    fn now_monotonic(&self) -> Instant;
    fn now_unix_secs(&self) -> i64;
}

/// Production clock backed by `tokio::time::Instant` and `chrono::Utc`.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemSupervisorClock;

impl SupervisorClock for SystemSupervisorClock {
    fn now_monotonic(&self) -> Instant {
        Instant::now()
    }

    fn now_unix_secs(&self) -> i64 {
        chrono::Utc::now().timestamp()
    }
}

/// Parse the optional `x-talos-route-state-revision` heartbeat response header.
///
/// Returns `Some(revision)` only for a strictly positive integer revision.
pub fn parse_route_state_hint_header(value: &str) -> Option<u64> {
    let parsed = value.trim().parse::<u64>().ok()?;
    (parsed > 0).then_some(parsed)
}

/// Injected dependencies required to start [`ConnectorSupervisor`].
pub struct ConnectorSupervisorDeps {
    pub pull_client: Arc<dyn RouteStatePullClient>,
    pub restricted_listener: Arc<dyn RestrictedListenerController>,
    pub managed_connector: Arc<dyn ManagedConnectorController>,
    pub activity_source: Arc<dyn RouteActivitySource>,
    pub clock: Arc<dyn SupervisorClock>,
}

/// Running Host connector supervisor handle.
///
/// One owner per live Host registration. Exposes heartbeat-hint, wake and
/// immediate reconciliation triggers, live state snapshots and graceful stop.
pub struct ConnectorSupervisor {
    shared: Arc<Mutex<state::SupervisorState>>,
    activity_source: Arc<dyn RouteActivitySource>,
    snapshot_rx: watch::Receiver<SupervisorSnapshot>,
    trigger: Arc<Notify>,
    stop: CancellationToken,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl ConnectorSupervisor {
    /// Start the connector supervisor background loop for the given lease watch.
    pub fn start(
        config: ConnectorSupervisorConfig,
        leases: watch::Receiver<Option<ConnectionLeaseUpdate>>,
        deps: ConnectorSupervisorDeps,
    ) -> Self {
        let initial_state = state::SupervisorState::new(config.public_forwarder);
        let initial_snapshot = initial_state.snapshot();
        let shared = Arc::new(Mutex::new(initial_state));
        let activity_source = Arc::clone(&deps.activity_source);
        let (snapshot_tx, snapshot_rx) = watch::channel(initial_snapshot);
        let trigger = deps.managed_connector.health_trigger().unwrap_or_default();
        let stop = CancellationToken::new();

        let task = tokio::spawn(runner::run_supervisor_loop(
            config,
            leases,
            deps,
            Arc::clone(&shared),
            snapshot_tx,
            Arc::clone(&trigger),
            stop.clone(),
        ));

        Self {
            shared,
            activity_source,
            snapshot_rx,
            trigger,
            stop,
            task: Mutex::new(Some(task)),
        }
    }

    /// Notify the supervisor that a heartbeat response carried a newer desired
    /// route-state revision hint.
    ///
    /// Returns `true` if the hint is newer than the last applied desired
    /// revision and triggered an immediate bounded HTTPS pull.
    pub fn notify_heartbeat_hint(&self, hinted_revision: u64) -> bool {
        if hinted_revision == 0 {
            return false;
        }
        let should_pull = {
            let mut guard = self.shared.lock().expect("connector supervisor state lock");
            guard.record_heartbeat_hint(hinted_revision)
        };
        if should_pull {
            self.trigger.notify_one();
        }
        should_pull
    }

    /// Convenience wrapper accepting the raw `x-talos-route-state-revision` header value.
    pub fn notify_heartbeat_hint_header(&self, header_value: Option<&str>) -> bool {
        header_value
            .and_then(parse_route_state_hint_header)
            .is_some_and(|revision| self.notify_heartbeat_hint(revision))
    }

    /// Notify the supervisor that the Host resumed from sleep/suspend.
    ///
    /// Forces an immediate lease freshness check (failing closed if expired)
    /// and a fresh bounded `route-state` pull before serving further traffic.
    pub fn notify_wake(&self) {
        {
            let mut guard = self.shared.lock().expect("connector supervisor state lock");
            guard.mark_wake_pending();
            self.activity_source.on_wake();
        }
        self.trigger.notify_one();
    }

    /// Request an immediate bounded `route-state` reconciliation pull.
    pub fn trigger_reconcile(&self) {
        {
            let mut guard = self.shared.lock().expect("connector supervisor state lock");
            guard.mark_reconcile_requested();
        }
        self.trigger.notify_one();
    }

    /// Latest observable supervisor state snapshot.
    pub fn snapshot(&self) -> SupervisorSnapshot {
        self.snapshot_rx.borrow().clone()
    }

    /// Subscribe to supervisor state transitions (e.g. for authority epoch updates).
    pub fn subscribe(&self) -> watch::Receiver<SupervisorSnapshot> {
        self.snapshot_rx.clone()
    }

    /// Forward heartbeat route-state revision hints from [`crate::connections_session::ConnectionsSession::route_state_hints`]
    /// into this supervisor until shutdown or channel close.
    pub fn attach_heartbeat_hints(
        &self,
        mut hints: watch::Receiver<Option<u64>>,
    ) -> JoinHandle<()> {
        let shared = Arc::clone(&self.shared);
        let trigger = Arc::clone(&self.trigger);
        let stop = self.stop.clone();
        tokio::spawn(async move {
            loop {
                if let Some(revision) = *hints.borrow_and_update() {
                    if revision > 0 {
                        let should_pull = {
                            let mut guard = shared.lock().expect("connector supervisor state lock");
                            guard.record_heartbeat_hint(revision)
                        };
                        if should_pull {
                            trigger.notify_one();
                        }
                    }
                }
                tokio::select! {
                    biased;
                    _ = stop.cancelled() => break,
                    changed = hints.changed() => {
                        if changed.is_err() {
                            break;
                        }
                    }
                }
            }
        })
    }

    /// Gracefully stop the supervisor loop, managed connector and restricted listener.
    pub async fn shutdown(&self) {
        self.stop.cancel();
        self.trigger.notify_waiters();
        let handle = self
            .task
            .lock()
            .expect("connector supervisor task lock")
            .take();
        if let Some(handle) = handle {
            if let Err(error) = handle.await {
                if !error.is_cancelled() {
                    tracing::error!(?error, "Connector supervisor task exited with join error");
                }
            }
        }
    }
}

impl Drop for ConnectorSupervisor {
    fn drop(&mut self) {
        self.stop.cancel();
        self.trigger.notify_waiters();
        if let Ok(mut guard) = self.task.lock() {
            if let Some(handle) = guard.take() {
                handle.abort();
            }
        }
    }
}
