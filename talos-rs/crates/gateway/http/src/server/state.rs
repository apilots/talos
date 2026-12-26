use std::sync::Arc;

use talos_auth::AuthService;
#[cfg(test)]
use talos_auth::CloudSessionCache;
use talos_gateway::Gateway;
#[cfg(test)]
use talos_service::TalosService;
#[cfg(test)]
use talos_service::TimelineEventService;
use talos_types::TalosConfig;

use super::lifecycle::ServerLifecycle;

#[derive(Clone)]
pub(super) struct HttpApiState {
    pub(super) computer_router: Option<Arc<dyn super::computer_routing::ProductRequestRouter>>,
    #[cfg(test)]
    pub(super) app: Arc<TalosService>,
    pub(super) gateway: Arc<Gateway>,
    #[cfg(test)]
    pub(super) event_service: Arc<TimelineEventService>,
    pub(super) base_config: TalosConfig,
    pub(super) auth_service: Arc<dyn AuthService>,
    pub(super) auth_disabled: bool,
    pub(super) lifecycle: Arc<ServerLifecycle>,
}

impl HttpApiState {
    pub(super) fn new(
        gateway: Arc<Gateway>,
        #[cfg(test)] app: Arc<TalosService>,
        #[cfg(test)] event_service: Arc<TimelineEventService>,
        base_config: TalosConfig,
        auth_service: Arc<dyn AuthService>,
        auth_disabled: bool,
        lifecycle: Arc<ServerLifecycle>,
    ) -> Self {
        Self {
            computer_router: None,
            #[cfg(test)]
            app,
            gateway,
            #[cfg(test)]
            event_service,
            base_config,
            auth_service,
            auth_disabled,
            lifecycle,
        }
    }

    #[cfg(test)]
    pub(super) fn with_cloud_session_cache(self, cache: CloudSessionCache) -> Self {
        self.app
            .account
            .set_cloud_session_cache(cache)
            .expect("cloud session cache should configure");
        self
    }
}
