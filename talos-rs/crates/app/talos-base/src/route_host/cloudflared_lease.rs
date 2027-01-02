//! Bind the optional connector to both the live registration and the authority
//! accepted for this Host incarnation, including during a blocking cold start.

use std::sync::Arc;
use std::time::Duration;

use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::computer_routes::{PublicForwarderKind, RouteBindingActivity};
use tokio::sync::watch;

use crate::connections_session::ConnectionLeaseUpdate;
use crate::connector_supervisor::{
    ConnectorSupervisorConfig, ConnectorSupervisorDeps, RouteActivitySource, SystemSupervisorClock,
    DEFAULT_CLOCK_UNCERTAINTY,
};
use crate::remote_sessions::HostAuthorityContext;

use super::{
    CloudflaredConfig, CloudflaredController, PilotHostSupervisor, RestrictedGatewayListeners,
    RouteHostHandle, StateTransportPullAdapter,
};

impl RouteHostHandle {
    /// Explicit opt-in for a remotely managed Tunnel. Control must verify the
    /// restricted HTTPS service, TLS trust, hostname and terminal deny rule
    /// before issuing a token. A token holder cannot constrain remote ingress.
    pub fn start_cloudflared_supervisor(
        self: &Arc<Self>,
        leases: watch::Receiver<Option<ConnectionLeaseUpdate>>,
        route_state_hints: watch::Receiver<Option<u64>>,
        listeners: Arc<RestrictedGatewayListeners>,
        connector: CloudflaredConfig,
        zone: String,
    ) -> TalosResult<PilotHostSupervisor> {
        if !listeners.matches_tunnel(self, &connector.local_target) {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Cloudflared requires this Host's fixed restricted Tunnel listener.",
            ));
        }
        let (accepted, authority) = watch::channel(None);
        let mut controller = CloudflaredController::new(connector)?;
        let identity = super::edge_probe::EdgeIdentity {
            zone,
            computer: listeners.computer_id().to_owned(),
            key_ref: self.host_key_ref().to_owned(),
            verification_key: self.host_verification_key().to_owned(),
        };
        identity.validate()?;
        controller.identity = Some(Arc::new(identity));
        controller.lease = Some(ConnectorLease {
            registration: leases.clone(),
            authority,
        });
        let mut config = ConnectorSupervisorConfig::new(
            PublicForwarderKind::Cloudflare,
            self.host_verification_key(),
            self.host_key_ref(),
        );
        config.require_command_fence = true;
        config.keep_restricted_listener_for_direct = listeners.has_direct_listener();
        Ok(self.start_supervisor_with_deps(
            config,
            leases,
            route_state_hints,
            ConnectorSupervisorDeps {
                pull_client: Arc::new(StateTransportPullAdapter {
                    inner: Arc::clone(&self.state_transport),
                }),
                restricted_listener: listeners,
                managed_connector: Arc::new(controller),
                activity_source: Arc::new(ConnectorActivity {
                    host: Arc::clone(self),
                    accepted,
                }),
                clock: Arc::new(SystemSupervisorClock),
            },
        ))
    }
}

struct ConnectorActivity {
    host: Arc<RouteHostHandle>,
    accepted: watch::Sender<Option<HostAuthorityContext>>,
}

impl RouteActivitySource for ConnectorActivity {
    fn binding_activities(&self) -> Vec<RouteBindingActivity> {
        self.host.binding_activities()
    }

    fn on_authority_accepted(&self, authority: HostAuthorityContext) -> bool {
        if self.host.update_authority(authority.clone()) {
            let _ = self.accepted.send_replace(Some(authority));
            true
        } else {
            let _ = self.accepted.send_replace(None);
            false
        }
    }

    fn requires_fresh_incarnation_for(&self, host_incarnation: &str) -> bool {
        self.host.requires_fresh_incarnation_for(host_incarnation)
    }

    fn on_lease_invalidated(&self) {
        let _ = self.accepted.send_replace(None);
        self.host.update_lease(None);
    }

    fn on_wake(&self) {
        let _ = self.accepted.send_replace(None);
        self.host.notify_wake();
    }
}

#[derive(Clone)]
pub(super) struct ConnectorLease {
    registration: watch::Receiver<Option<ConnectionLeaseUpdate>>,
    authority: watch::Receiver<Option<HostAuthorityContext>>,
}

impl ConnectorLease {
    fn remaining(&mut self, incarnation: &str) -> Option<Duration> {
        let authority = self.authority.borrow_and_update();
        let accepted = authority.as_ref()?;
        let lease = accepted.lease.as_ref()?;
        let registration = self.registration.borrow_and_update();
        let live = registration.as_ref()?;
        if accepted.host_incarnation != incarnation
            || live.auth != lease.auth
            || live.owner_user_id != lease.owner_user_id
        {
            return None;
        }
        let expiry = live.lease_expires_at.min(lease.lease_expires_at);
        let seconds = expiry.checked_sub(chrono::Utc::now().timestamp())?;
        let remaining = Duration::from_secs(u64::try_from(seconds).ok()?)
            .checked_sub(DEFAULT_CLOCK_UNCERTAINTY)?;
        (!remaining.is_zero()).then_some(remaining)
    }

    pub(super) async fn revoked(mut self, incarnation: &str) {
        while let Some(remaining) = self.remaining(incarnation) {
            tokio::select! {
                biased;
                _ = tokio::time::sleep(remaining) => return,
                changed = self.registration.changed() => if changed.is_err() { return; },
                changed = self.authority.changed() => if changed.is_err() { return; },
            }
        }
    }
}
