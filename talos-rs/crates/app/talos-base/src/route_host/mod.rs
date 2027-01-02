//! Host-side restricted route ingress authority, Ed25519 challenge/device proof
//! cryptography, and fixed-HTTPS outbound Control transport for feat-075 stage 4.
//!
//! Provides a narrow [`RouteHostHandle`] facade for `ConnectorSupervisor` to:
//! - publish `route-state` with the Host's Ed25519 verification key,
//! - synchronize lease, authority epoch, wake and push control updates into
//!   [`crate::remote_sessions::RemoteSessionRegistry`], and
//! - construct [`HostRouteIngressAuthority`] adapters for `HttpServer::restricted_remote_router`.

mod authority;
#[cfg(unix)]
mod cloudflared;
#[cfg(unix)]
mod cloudflared_lease;
#[cfg(unix)]
pub(crate) mod configured;
mod control_transport;
#[cfg(unix)]
mod edge_probe;
mod gateway_listeners;
mod listener;
mod listener_limits;
mod proof;
mod replay;

use std::sync::Arc;

use async_trait::async_trait;
use talos_error::TalosResult;
use talos_types::computer_routes::{
    HostControlUpdate, HostRouteStateRequest, HostRouteStateResponse, PublicForwarderKind,
    RouteBindingActivity, RouteStateRequestFenceHeaders, RouteStateResponseFenceHeaders,
};
use talos_types::ConnectionAuth;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::connections_session::ConnectionLeaseUpdate;
use crate::connector_supervisor::{
    ConnectorSupervisor, ConnectorSupervisorConfig, ConnectorSupervisorDeps,
    ManagedConnectorController, RestrictedListenerController, RouteActivitySource,
    RouteStatePullClient, SupervisorClock, SystemSupervisorClock,
};
use crate::remote_sessions::{
    HostAuthorityContext, RemoteControlTransport, RemoteSessionClock, RemoteSessionConfig,
    RemoteSessionError, RemoteSessionRegistry, SystemRemoteSessionClock,
};

pub use authority::{
    HostRouteIngressAuthority, RouteIngressAuthorityConfig, RouteIngressBinding,
    DEFAULT_CHALLENGE_TTL, DEFAULT_MAX_CLOCK_SKEW, DEFAULT_MAX_INDEXED_SESSIONS,
    DEFAULT_MAX_PROOF_TTL, DEFAULT_MAX_REPLAY_ENTRIES, MAX_CHALLENGE_NONCE_BYTES,
};
#[cfg(unix)]
pub use cloudflared::{CloudflaredConfig, CloudflaredController};
pub use control_transport::{
    RouteControlClient, RouteControlClientConfig, RouteControlStateTransport,
    DEFAULT_CONTROL_CONNECT_TIMEOUT, DEFAULT_CONTROL_REDEEM_TIMEOUT, DEFAULT_CONTROL_STATE_TIMEOUT,
    DEFAULT_MAX_CONTROL_RESPONSE_BYTES,
};
pub use gateway_listeners::{DirectListenerSpec, RestrictedGatewayListeners, TunnelListenerSpec};
pub use listener::{
    validate_approved_listener_addr, DirectPublicationConfig, RestrictedHttpsListener,
    RestrictedHttpsListenerConfig, RestrictedTlsIdentity,
    DEFAULT_RESTRICTED_LISTENER_HANDSHAKE_TIMEOUT, DEFAULT_RESTRICTED_LISTENER_HEADER_TIMEOUT,
    DEFAULT_RESTRICTED_LISTENER_MAX_CONNECTIONS, DEFAULT_RESTRICTED_LISTENER_STOP_TIMEOUT,
};
pub use listener_limits::{
    DEFAULT_RESTRICTED_LISTENER_MAX_CONNS_PER_SOURCE,
    DEFAULT_RESTRICTED_LISTENER_MAX_SETUP_BODY_BYTES,
    DEFAULT_RESTRICTED_LISTENER_MAX_TRACKED_SOURCES, DEFAULT_RESTRICTED_LISTENER_SETUP_RATE_LIMIT,
    DEFAULT_RESTRICTED_LISTENER_SETUP_RATE_WINDOW, DEFAULT_RESTRICTED_LISTENER_SETUP_TIMEOUT,
};
pub use proof::{
    constant_time_eq_bytes, derive_host_key_ref, sha256_base64url, sha256_bytes,
    verify_host_challenge_proof, DeviceProofVerifier, DevicePublicKeyStore,
    Ed25519DeviceProofVerifier, Ed25519HostProofSigner, HostChallengeTranscript, HostProofSigner,
    InMemoryDeviceKeyStore, RequestDeviceProof, SessionCreateDeviceProof, DEVICE_PROOF_VERSION_V1,
    MAX_ENCODED_DEVICE_PROOF_BYTES, MAX_PROOF_NONCE_BYTES,
};

/// Narrow Host-side coordinator facade consumed by `ConnectorSupervisor` and
/// restricted Direct/Tunnel listener wiring.
pub struct RouteHostHandle {
    registry: Arc<RemoteSessionRegistry>,
    state_transport: Arc<dyn RouteControlStateTransport>,
    host_signer: Arc<dyn HostProofSigner>,
    device_verifier: Arc<dyn DeviceProofVerifier>,
    clock: Arc<dyn RemoteSessionClock>,
    ingress_config: RouteIngressAuthorityConfig,
}

impl RouteHostHandle {
    /// Start a production [`RouteHostHandle`] over a fixed-HTTPS [`RouteControlClient`],
    /// an ephemeral Ed25519 [`HostProofSigner`], and an injected fail-closed [`DeviceProofVerifier`].
    pub fn start(
        authority: HostAuthorityContext,
        control_client: Arc<RouteControlClient>,
        host_signer: Arc<dyn HostProofSigner>,
        device_verifier: Arc<dyn DeviceProofVerifier>,
        session_config: RemoteSessionConfig,
        ingress_config: RouteIngressAuthorityConfig,
    ) -> Self {
        let control_transport: Arc<dyn RemoteControlTransport> = control_client.clone();
        let state_transport: Arc<dyn RouteControlStateTransport> = control_client;
        Self::start_with_parts(
            authority,
            control_transport,
            state_transport,
            host_signer,
            device_verifier,
            Arc::new(SystemRemoteSessionClock),
            session_config,
            ingress_config,
        )
    }

    /// Start a [`RouteHostHandle`] with explicitly injected transports and clock.
    #[allow(clippy::too_many_arguments)]
    pub fn start_with_parts(
        authority: HostAuthorityContext,
        control_transport: Arc<dyn RemoteControlTransport>,
        state_transport: Arc<dyn RouteControlStateTransport>,
        host_signer: Arc<dyn HostProofSigner>,
        device_verifier: Arc<dyn DeviceProofVerifier>,
        clock: Arc<dyn RemoteSessionClock>,
        session_config: RemoteSessionConfig,
        ingress_config: RouteIngressAuthorityConfig,
    ) -> Self {
        let registry = Arc::new(RemoteSessionRegistry::start_with_clock(
            authority,
            control_transport,
            Arc::clone(&clock),
            session_config,
        ));
        Self {
            registry,
            state_transport,
            host_signer,
            device_verifier,
            clock,
            ingress_config,
        }
    }

    pub fn host_key_ref(&self) -> &str {
        self.host_signer.host_key_ref()
    }

    pub fn host_verification_key(&self) -> &str {
        self.host_signer.host_verification_key()
    }

    pub fn registry(&self) -> &Arc<RemoteSessionRegistry> {
        &self.registry
    }

    /// Build a [`HostRouteIngressAuthority`] adapter for one Direct or Tunnel listener.
    pub fn ingress_authority(
        &self,
        binding: RouteIngressBinding,
    ) -> TalosResult<Arc<HostRouteIngressAuthority>> {
        let authority = HostRouteIngressAuthority::new_with_clock(
            binding,
            Arc::clone(&self.registry),
            Arc::clone(&self.host_signer),
            Arc::clone(&self.device_verifier),
            Arc::clone(&self.clock),
            self.ingress_config.clone(),
        )?;
        Ok(Arc::new(authority))
    }

    /// Publish Host route state and fetch desired connector state from Control.
    pub async fn post_route_state(
        &self,
        lease: &ConnectionAuth,
        request: HostRouteStateRequest,
    ) -> TalosResult<HostRouteStateResponse> {
        self.state_transport.post_route_state(lease, request).await
    }

    pub fn update_authority(&self, authority: HostAuthorityContext) -> bool {
        self.registry.update_authority(authority)
    }

    pub fn requires_fresh_incarnation_for(&self, host_incarnation: &str) -> bool {
        self.registry
            .requires_fresh_incarnation_for(host_incarnation)
    }

    pub fn update_lease(&self, lease: Option<ConnectionLeaseUpdate>) {
        self.registry.update_lease(lease);
    }

    pub fn notify_wake(&self) {
        self.registry.notify_wake();
    }

    pub fn apply_control_update(
        &self,
        update: HostControlUpdate,
    ) -> Result<bool, RemoteSessionError> {
        self.registry.apply_control_update(update)
    }

    pub fn binding_activities(&self) -> Vec<RouteBindingActivity> {
        self.registry.binding_activities()
    }

    pub async fn shutdown(&self) {
        self.registry.shutdown().await;
    }

    /// Compose a live [`ConnectorSupervisor`] wired to this handle's
    /// `RouteControlStateTransport`, `RemoteSessionRegistry` (via
    /// `RouteActivitySource` callbacks), concrete [`RestrictedGatewayListeners`],
    /// `ConnectionsSession::lease_updates` / `route_state_hints`, and a supplied
    /// managed connector.
    ///
    /// Derives `host_verification_key`, `host_key_ref` and
    /// `keep_restricted_listener_for_direct` directly from this handle's signer
    /// and the supplied `RestrictedGatewayListeners`.
    pub fn start_pilot_supervisor(
        self: &Arc<Self>,
        public_forwarder: PublicForwarderKind,
        leases: watch::Receiver<Option<ConnectionLeaseUpdate>>,
        route_state_hints: watch::Receiver<Option<u64>>,
        listeners: Arc<RestrictedGatewayListeners>,
        managed_connector: Arc<dyn ManagedConnectorController>,
    ) -> PilotHostSupervisor {
        let mut config = ConnectorSupervisorConfig::new(
            public_forwarder,
            self.host_verification_key(),
            self.host_key_ref(),
        );
        config.keep_restricted_listener_for_direct = listeners.has_direct_listener();
        self.start_pilot_supervisor_inner(
            config,
            leases,
            route_state_hints,
            listeners,
            managed_connector,
            Arc::new(SystemSupervisorClock),
        )
    }

    fn start_pilot_supervisor_inner(
        self: &Arc<Self>,
        config: ConnectorSupervisorConfig,
        leases: watch::Receiver<Option<ConnectionLeaseUpdate>>,
        route_state_hints: watch::Receiver<Option<u64>>,
        listeners: Arc<dyn RestrictedListenerController>,
        managed_connector: Arc<dyn ManagedConnectorController>,
        clock: Arc<dyn SupervisorClock>,
    ) -> PilotHostSupervisor {
        self.start_supervisor_with_deps(
            config,
            leases,
            route_state_hints,
            ConnectorSupervisorDeps {
                pull_client: Arc::new(StateTransportPullAdapter {
                    inner: Arc::clone(&self.state_transport),
                }),
                restricted_listener: listeners,
                managed_connector,
                activity_source: Arc::clone(self) as Arc<dyn RouteActivitySource>,
                clock,
            },
        )
    }

    fn start_supervisor_with_deps(
        self: &Arc<Self>,
        config: ConnectorSupervisorConfig,
        leases: watch::Receiver<Option<ConnectionLeaseUpdate>>,
        route_state_hints: watch::Receiver<Option<u64>>,
        deps: ConnectorSupervisorDeps,
    ) -> PilotHostSupervisor {
        let supervisor = ConnectorSupervisor::start(config, leases, deps);
        let hint_task = supervisor.attach_heartbeat_hints(route_state_hints);
        PilotHostSupervisor {
            supervisor,
            route_host: Arc::clone(self),
            hint_task: Some(hint_task),
        }
    }
}

/// Running opt-in local pilot Host composition combining [`ConnectorSupervisor`],
/// heartbeat hint forwarding, and [`RouteHostHandle`].
pub struct PilotHostSupervisor {
    supervisor: ConnectorSupervisor,
    route_host: Arc<RouteHostHandle>,
    hint_task: Option<JoinHandle<()>>,
}

impl PilotHostSupervisor {
    pub fn supervisor(&self) -> &ConnectorSupervisor {
        &self.supervisor
    }

    pub fn route_host(&self) -> &Arc<RouteHostHandle> {
        &self.route_host
    }

    pub async fn shutdown(mut self) {
        self.supervisor.shutdown().await;
        if let Some(task) = self.hint_task.take() {
            let _ = task.await;
        }
        self.route_host.shutdown().await;
    }
}

impl Drop for PilotHostSupervisor {
    fn drop(&mut self) {
        if let Some(task) = self.hint_task.take() {
            task.abort();
        }
    }
}

struct StateTransportPullAdapter {
    inner: Arc<dyn RouteControlStateTransport>,
}

#[async_trait]
impl RouteStatePullClient for StateTransportPullAdapter {
    async fn exchange_route_state(
        &self,
        lease: &ConnectionAuth,
        request: HostRouteStateRequest,
    ) -> TalosResult<HostRouteStateResponse> {
        self.inner.post_route_state(lease, request).await
    }

    async fn exchange_route_state_with_fence(
        &self,
        lease: &ConnectionAuth,
        request: HostRouteStateRequest,
        fence_headers: RouteStateRequestFenceHeaders,
    ) -> TalosResult<(HostRouteStateResponse, RouteStateResponseFenceHeaders)> {
        self.inner
            .post_route_state_with_fence(lease, request, fence_headers)
            .await
    }
}

impl RouteActivitySource for RouteHostHandle {
    fn binding_activities(&self) -> Vec<RouteBindingActivity> {
        RouteHostHandle::binding_activities(self)
    }

    fn on_authority_accepted(&self, authority: HostAuthorityContext) -> bool {
        self.update_authority(authority)
    }

    fn requires_fresh_incarnation_for(&self, host_incarnation: &str) -> bool {
        RouteHostHandle::requires_fresh_incarnation_for(self, host_incarnation)
    }

    fn on_lease_invalidated(&self) {
        self.update_lease(None);
    }

    fn on_wake(&self) {
        self.notify_wake();
    }
}
