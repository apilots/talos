use std::time::Duration;

use talos_types::computer_routes::{ClientNegotiationPolicy, MAX_DEMAND_RESERVATION_SECS};

use super::super::network::NetworkObserver;
use super::{
    ComputerScopeKey, DEFAULT_COLD_LAN_PROBE_BUDGET, DEFAULT_CONTROL_TIMEOUT,
    DEFAULT_LAN_SUPPRESSION_TTL, DEFAULT_OPERATION_TIMEOUT,
};

/// Configuration for a scoped [`ComputerConnectionManager`].
#[derive(Clone)]
pub struct ComputerRouteConfig {
    pub control_origin: String,
    pub issuer: String,
    pub account_id: String,
    pub computer_id: String,
    pub device_key_id: String,
    pub access_token: String,
    pub negotiation_policy: ClientNegotiationPolicy,
    pub cold_lan_probe_budget: Duration,
    pub lan_suppression_ttl: Duration,
    pub control_timeout: Duration,
    pub operation_timeout: Duration,
    pub demand_max_wait: Duration,
    pub network_observer: NetworkObserver,
}

impl std::fmt::Debug for ComputerRouteConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ComputerRouteConfig")
            .field("control_origin", &self.control_origin)
            .field("issuer", &self.issuer)
            .field("account_id", &self.account_id)
            .field("computer_id", &self.computer_id)
            .field("device_key_id", &self.device_key_id)
            .field("access_token", &"[REDACTED]")
            .field("negotiation_policy", &self.negotiation_policy)
            .field("cold_lan_probe_budget", &self.cold_lan_probe_budget)
            .field("lan_suppression_ttl", &self.lan_suppression_ttl)
            .field("network_observer", &self.network_observer)
            .finish()
    }
}

impl ComputerRouteConfig {
    pub fn new(
        control_origin: impl Into<String>,
        issuer: impl Into<String>,
        account_id: impl Into<String>,
        computer_id: impl Into<String>,
        device_key_id: impl Into<String>,
        access_token: impl Into<String>,
    ) -> Self {
        Self {
            control_origin: control_origin.into(),
            issuer: issuer.into(),
            account_id: account_id.into(),
            computer_id: computer_id.into(),
            device_key_id: device_key_id.into(),
            access_token: access_token.into(),
            negotiation_policy: ClientNegotiationPolicy::v1_remote(true, false),
            cold_lan_probe_budget: DEFAULT_COLD_LAN_PROBE_BUDGET,
            lan_suppression_ttl: DEFAULT_LAN_SUPPRESSION_TTL,
            control_timeout: DEFAULT_CONTROL_TIMEOUT,
            operation_timeout: DEFAULT_OPERATION_TIMEOUT,
            demand_max_wait: Duration::from_secs(MAX_DEMAND_RESERVATION_SECS as u64),
            network_observer: NetworkObserver::os_default(),
        }
    }

    pub fn with_network_observer(mut self, observer: NetworkObserver) -> Self {
        self.network_observer = observer;
        self
    }

    pub fn without_network_observation(mut self) -> Self {
        self.network_observer = NetworkObserver::unobservable();
        self
    }

    pub fn scope_key(&self) -> ComputerScopeKey {
        ComputerScopeKey {
            issuer: self.issuer.clone(),
            account_id: self.account_id.clone(),
            computer_id: self.computer_id.clone(),
        }
    }
}
