//! Host composition over original Stores, authenticated SDKs and notifications.
use std::{collections::HashMap, sync::Arc};

use talos_auth::RequestIdentity;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::{node::SqliteNodeStore, session::SqliteSessionStore};

pub(crate) struct ApplicationStores {
    #[cfg(test)]
    pub storage: Arc<dyn talos_storage::Storage>,
    pub sessions: Arc<SqliteSessionStore>,
    pub nodes: Arc<SqliteNodeStore>,
}

#[cfg(feature = "relay-client")]
pub(crate) struct ProductRelayTask {
    #[cfg(unix)]
    pub permission: Option<crate::route_host::configured::HostPermission>,
    pub handle: tokio::task::JoinHandle<()>,
    pub stop: tokio_util::sync::CancellationToken,
}

pub(crate) struct ApplicationHost {
    pub registration_policy: crate::ComputerRegistration,
    pub self_weak: std::sync::Weak<Self>,
    pub computer_directory: super::application_computer_directory::ComputerDirectory,
    pub registration_retirement: tokio::sync::Mutex<()>,
    #[cfg(feature = "relay-client")]
    pub product_router: axum::Router,
    pub gateway: Arc<talos_gateway::Gateway>,
    #[cfg(feature = "relay-client")]
    pub product_relay: tokio::sync::Mutex<Option<ProductRelayTask>>,
    pub config: talos_config::Config,
    pub runtime_policy: talos_types::RuntimePolicy,
    pub stores: Arc<ApplicationStores>,
    pub auth_service: Arc<dyn talos_auth::AuthService>,
    pub service: Arc<talos_service::TalosService>,
    pub execution: Option<crate::assembly::ExecutionRuntime>,
    pub connections_session:
        Arc<tokio::sync::Mutex<Option<crate::connections_session::ConnectionsSession>>>,
    pub registration_failures: tokio::sync::watch::Sender<Option<talos_error::ApiError>>,
    pub local_owner: std::sync::RwLock<Option<String>>,
    pub tokens: std::sync::RwLock<
        HashMap<String, Arc<std::sync::RwLock<super::management_host::AccountCredential>>>,
    >,
    pub lifecycle: tokio::sync::Mutex<()>,
    pub local_gateway: crate::local_gateway::LocalGatewaySlot,
    pub drain_started: tokio_util::sync::CancellationToken,
    pub reconciliation_task: tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
    pub background: std::sync::Mutex<super::application_account_refresh::RefreshTasks>,
}

impl Drop for ApplicationHost {
    fn drop(&mut self) {
        self.drain_started.cancel();
        if let Some(task) = self.reconciliation_task.get_mut().take() {
            task.abort();
        }
        #[cfg(feature = "relay-client")]
        if let Some(relay) = self.product_relay.get_mut().take() {
            relay.stop.cancel();
            relay.handle.abort();
        }
    }
}

impl crate::TalosApplicationRuntime {
    pub async fn shutdown_host(&self) -> TalosResult<()> {
        self.host.shutdown().await
    }

    pub async fn connect_computer(
        &self,
        actor: &RequestIdentity,
        computer_id: &str,
    ) -> TalosResult<()> {
        self.host.connect_computer(actor, computer_id).await
    }
}

impl ApplicationHost {
    #[cfg(feature = "relay-client")]
    pub(crate) async fn stop_product_relay(&self) {
        let mut task = self.product_relay.lock().await;
        Self::retire_transport(&mut task).await;
    }

    #[cfg(feature = "relay-client")]
    pub(crate) async fn refresh_product_relay(&self) -> TalosResult<()> {
        use crate::connector_supervisor::{
            is_transient_discovery_error, native_wss_allowed, negotiate_and_pin_capabilities,
            routes_pilot_enabled, PinnedCapabilityGuard,
        };
        use talos_types::computer_routes::{ClientNegotiationPolicy, NegotiatedRouteMode};

        let mut task = self.product_relay.lock().await;
        let Some((leases, hints, pinned, stop, node_id)) = self
            .connections_session
            .lock()
            .await
            .as_ref()
            .map(|registration| {
                (
                    registration.lease_updates(),
                    registration.route_state_hints(),
                    registration.pinned_route_mode(),
                    registration.product_stop(),
                    registration.node_id().to_owned(),
                )
            })
        else {
            Self::retire_transport(&mut task).await;
            return Ok(());
        };
        let task_running = task
            .as_ref()
            .is_some_and(|relay| !relay.stop.is_cancelled() && !relay.handle.is_finished());
        let pilot = routes_pilot_enabled();
        if task_running && !pilot {
            return Ok(());
        }
        let config = self.config.reload()?;
        let Some(runner) = config.connections.registration else {
            Self::retire_transport(&mut task).await;
            return Ok(());
        };
        if runner.node_id != node_id {
            Self::retire_transport(&mut task).await;
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Computer registration changed during transport startup.",
            ));
        }
        let endpoint = config.connections.base_url;
        runner.verify_issuer(&endpoint)?;
        runner.verify_issuer(&self.config.connections.base_url)?;
        let tls = crate::connections_session::RelayTlsTrust::from_ca_file(
            config.connections.trusted_ca_file.as_deref(),
        )?;
        let route_file = std::env::var_os("TALOS_CONNECTIONS_ROUTE_HOST_FILE").filter(|_| pilot);
        #[cfg(unix)]
        let permission = match route_file
            .as_ref()
            .map(|path| crate::route_host::configured::HostPermission::load(path.into()))
            .transpose()
        {
            Ok(value) => value,
            Err(error) => {
                Self::retire_transport(&mut task).await;
                return Err(error);
            }
        };
        #[cfg(unix)]
        let active = task_running
            && task
                .as_ref()
                .is_some_and(|relay| relay.permission == permission);
        #[cfg(not(unix))]
        let active = task_running;
        let (mode, pilot_guard) = if pilot {
            let policy = ClientNegotiationPolicy::v1_remote(true, true);
            let previous = pinned.lock().expect("pinned route mode lock").clone();
            match negotiate_and_pin_capabilities(&endpoint, &tls, &policy, &pinned).await {
                Ok(mode) => {
                    if active && previous.as_ref() == Some(&mode) {
                        return Ok(());
                    }
                    self.clear_transient_discovery_failure();
                    (mode, Some(PinnedCapabilityGuard { policy, pinned }))
                }
                Err(error) => {
                    talos_logging::report_error(&error);
                    self.registration_failures
                        .send_replace(Some(error.to_api_error()));
                    if is_transient_discovery_error(&error) {
                        // Preserve an already-running transport or recovery task on
                        // transient discovery failures; otherwise supervise recovery.
                        if !task_running && !stop.is_cancelled() {
                            let recovery_stop = stop.child_token();
                            let handle = self.spawn_product_relay_recovery(
                                node_id,
                                policy,
                                pinned,
                                leases,
                                hints,
                                route_file.map(std::path::PathBuf::from),
                                recovery_stop.clone(),
                            );
                            *task = Some(ProductRelayTask {
                                handle,
                                stop: recovery_stop,
                                #[cfg(unix)]
                                permission,
                            });
                        }
                    } else {
                        // Invalid trust settings, TLS verification failures or
                        // pinned mode conflicts must always fail closed.
                        Self::retire_transport(&mut task).await;
                    }
                    return Err(error);
                }
            }
        } else {
            (NegotiatedRouteMode::LegacyNative, None)
        };
        Self::retire_transport(&mut task).await;
        if stop.is_cancelled() {
            return Ok(());
        }
        #[cfg(unix)]
        let routes = if let Some(file) = permission.clone() {
            let http = self.configured_routes_http_server();
            crate::route_host::configured::ConfiguredRoutes::start(
                file,
                &mode,
                &node_id,
                &endpoint,
                &tls,
                Arc::new(http),
                hints.clone(),
            )?
        } else {
            None
        };
        #[cfg(not(unix))]
        {
            let _ = (&hints, &route_file);
            if route_file.is_some() {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Restricted Host credentials require Unix file permissions.",
                ));
            }
        }
        if !native_wss_allowed(&mode) && !matches!(mode, NegotiatedRouteMode::Standalone) {
            #[cfg(unix)]
            let configured = routes.is_some();
            #[cfg(not(unix))]
            let configured = false;
            if !configured {
                let error = TalosError::new(
                    ErrorCode::ServiceUnavailable,
                    CLOUDFLARE_UNCONFIGURED_MESSAGE,
                );
                self.registration_failures
                    .send_replace(Some(error.to_api_error()));
                return Err(error);
            }
            self.clear_unconfigured_failure();
        }
        let task_stop = stop.child_token();
        let handle = self.spawn_supervised_transport(
            endpoint,
            tls,
            node_id,
            mode,
            pilot_guard,
            leases,
            hints,
            #[cfg(unix)]
            permission.clone(),
            #[cfg(unix)]
            routes,
            task_stop.clone(),
        );
        *task = handle.map(|handle| ProductRelayTask {
            handle,
            stop: task_stop,
            #[cfg(unix)]
            permission,
        });
        Ok(())
    }

    #[cfg(all(feature = "relay-client", unix))]
    fn configured_routes_http_server(&self) -> talos_gateway_http::HttpServer {
        talos_gateway_http::HttpServer::new(
            self.gateway.clone(),
            self.auth_service.clone(),
            self.config.clone(),
            "127.0.0.1",
            0,
        )
        .with_routes(crate::product_capability_routes(self.runtime_policy))
    }

    #[cfg(feature = "relay-client")]
    fn clear_unconfigured_failure(&self) {
        self.registration_failures.send_if_modified(|failure| {
            if failure
                .as_ref()
                .is_some_and(|error| error.message == CLOUDFLARE_UNCONFIGURED_MESSAGE)
            {
                *failure = None;
                true
            } else {
                false
            }
        });
    }

    #[cfg(feature = "relay-client")]
    fn clear_transient_discovery_failure(&self) {
        self.registration_failures.send_if_modified(|failure| {
            if failure.as_ref().is_some_and(|error| {
                matches!(
                    error.code,
                    ErrorCode::ServiceUnavailable
                        | ErrorCode::Timeout
                        | ErrorCode::UsageLimitExceeded
                )
            }) {
                *failure = None;
                true
            } else {
                false
            }
        });
    }

    #[cfg(feature = "relay-client")]
    async fn retire_transport(task: &mut Option<ProductRelayTask>) {
        if let Some(relay) = task.take() {
            relay.stop.cancel();
            if let Err(error) = relay.handle.await {
                if !error.is_cancelled() {
                    talos_logging::report_error(&TalosError::internal_with_source(
                        "Product relay task failed.",
                        error,
                    ));
                }
            }
        }
    }

    pub(crate) async fn start_background_reconciliation(&self) {
        let mut slot = self.reconciliation_task.lock().await;
        if self.drain_started.is_cancelled() || slot.is_some() {
            return;
        }
        let service = self.service.clone();
        let stop = self.drain_started.clone();
        *slot = Some(tokio::spawn(async move {
            let mut timer = tokio::time::interval(std::time::Duration::from_secs(1));
            timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            timer.tick().await;
            loop {
                tokio::select! {
                    _ = stop.cancelled() => return,
                    _ = timer.tick() => {}
                }
                if let Err(error) = service.reconcile_interrupted_deliveries().await {
                    talos_logging::report_error(&error);
                    continue;
                }
                if let Err(error) = service.recover_worktree_switches().await {
                    talos_logging::report_error(&error);
                }
                if let Err(error) = service.recover_worktree_removals().await {
                    talos_logging::report_error(&error);
                }
                if let Err(error) = service.recover_swarms().await {
                    talos_logging::report_error(&error);
                }
            }
        }));
    }

    pub(crate) async fn stop_background_reconciliation(&self) -> TalosResult<()> {
        self.drain_started.cancel();
        self.local_gateway.stop().await;
        if let Some(task) = self.reconciliation_task.lock().await.take() {
            if let Err(error) = task.await {
                if error.is_panic() {
                    return Err(TalosError::internal_with_source(
                        "Background delivery reconciliation task panicked.",
                        error,
                    ));
                }
            }
        }
        Ok(())
    }

    pub(crate) async fn shutdown(&self) -> TalosResult<()> {
        let reconciliation_result = self.stop_background_reconciliation().await;
        self.shutdown_refreshes().await;
        #[cfg(feature = "relay-client")]
        self.stop_product_relay().await;
        self.tokens.write().expect("management tokens lock").clear();
        reconciliation_result
    }

    pub(crate) fn install_remote_management(&self) {
        if self.registration_policy == crate::ComputerRegistration::Enabled {
            self.service.nodes.set_remote_management(Arc::new(
                super::computer_management::GatewayComputerManagement {
                    host: self.self_weak.clone(),
                    config: self.config.clone(),
                },
            ));
        }
    }

    /// Verify an account-owned Server directory selection without opening an Agent stream.
    /// Product requests for remote computers belong to the Talos Server API.
    pub async fn connect_computer(
        &self,
        actor: &RequestIdentity,
        computer_id: &str,
    ) -> TalosResult<()> {
        let verified = self
            .verified_actor(
                &talos_service::Actor::regular(&actor.user_id)
                    .with_access_token(actor.access_token.clone().unwrap_or_default())
                    .with_role(actor.role)
                    .with_user_type(actor.user_type),
            )
            .await?;
        if !self.account_connections_allowed(&actor.user_id) {
            return Err(account_stopped());
        }
        let token = verified
            .access_token
            .as_deref()
            .expect("Verified account token");
        let started = std::time::Instant::now();
        let node = self
            .connections_client()?
            .get_computer(token, computer_id)
            .await?;
        if node.node_id != computer_id
            || node.owner_user_id.as_deref() != Some(actor.user_id.as_str())
        {
            return Err(TalosError::authorization_denied());
        }
        self.cache_confirmed_computer(
            &talos_service::Actor::regular(&actor.user_id)
                .with_access_token(actor.access_token.clone().unwrap_or_default())
                .with_role(actor.role)
                .with_user_type(actor.user_type),
            computer_id,
            &node,
            started,
        )
        .await?;
        Ok(())
    }
}

fn account_stopped() -> TalosError {
    TalosError::new(
        ErrorCode::Unauthenticated,
        "The management account is no longer active.",
    )
}

#[cfg(feature = "relay-client")]
const CLOUDFLARE_UNCONFIGURED_MESSAGE: &str =
    "Cloudflare Tunnel is unavailable. Configure TALOS_CONNECTIONS_ROUTE_HOST_FILE for this Computer.";

#[cfg(all(feature = "relay-client", unix))]
#[derive(PartialEq, Eq)]
enum RouteConfigState {
    Loaded([u8; 32]),
    Missing,
    InvalidFile,
    InvalidSettings([u8; 32]),
}

#[cfg(all(feature = "relay-client", unix))]
#[allow(clippy::too_many_arguments)]
async fn supervise_configured_routes(
    host_weak: std::sync::Weak<ApplicationHost>,
    route_path: std::path::PathBuf,
    initial_permission: Option<crate::route_host::configured::HostPermission>,
    mut current_routes: Option<crate::route_host::configured::ConfiguredRoutes>,
    mode: talos_types::computer_routes::NegotiatedRouteMode,
    node_id: String,
    endpoint: String,
    tls: crate::connections_session::RelayTlsTrust,
    mut leases: tokio::sync::watch::Receiver<
        Option<crate::connections_session::ConnectionLeaseUpdate>,
    >,
    hints: tokio::sync::watch::Receiver<Option<u64>>,
    native_allowed: bool,
    stop: tokio_util::sync::CancellationToken,
) {
    use crate::route_host::configured::{ConfiguredRoutes, HostPermission};
    use std::io::ErrorKind;

    let mut state = initial_permission.map(|p| RouteConfigState::Loaded(p.digest()));
    let mut poll = tokio::time::interval(std::time::Duration::from_secs(1));
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    poll.tick().await;

    loop {
        if stop.is_cancelled() {
            return;
        }
        if let Some(routes) = current_routes.take() {
            routes.run(leases.clone(), stop.clone()).await;
            if stop.is_cancelled() {
                return;
            }
            if leases.has_changed().is_err() {
                return;
            }
            // If the file on disk did not change (for example, lease identity mismatch),
            // wait for either the lease or the file to change before re-evaluating.
            let unchanged = matches!(
                (&state, HostPermission::load(route_path.clone())),
                (Some(RouteConfigState::Loaded(digest)), Ok(current)) if current.digest() == *digest
            );
            if unchanged {
                loop {
                    tokio::select! {
                        biased;
                        _ = stop.cancelled() => return,
                        changed = leases.changed() => {
                            if changed.is_err() {
                                return;
                            }
                            leases.borrow_and_update();
                            break;
                        }
                        _ = poll.tick() => {
                            let still_same = matches!(
                                (&state, HostPermission::load(route_path.clone())),
                                (Some(RouteConfigState::Loaded(digest)), Ok(current)) if current.digest() == *digest
                            );
                            if !still_same {
                                break;
                            }
                        }
                    }
                }
            }
        } else {
            // Wait for the route configuration file on disk to change or recover.
            loop {
                tokio::select! {
                    biased;
                    _ = stop.cancelled() => return,
                    changed = leases.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        leases.borrow_and_update();
                    }
                    _ = poll.tick() => {
                        let unchanged = match &state {
                            Some(RouteConfigState::Missing) => {
                                std::fs::symlink_metadata(&route_path)
                                    .is_err_and(|e| e.kind() == ErrorKind::NotFound)
                            }
                            Some(RouteConfigState::InvalidFile) => {
                                HostPermission::load(route_path.clone()).is_err()
                            }
                            Some(RouteConfigState::Loaded(digest))
                            | Some(RouteConfigState::InvalidSettings(digest)) => {
                                HostPermission::load(route_path.clone())
                                    .is_ok_and(|current| current.digest() == *digest)
                            }
                            None => false,
                        };
                        if !unchanged {
                            break;
                        }
                    }
                }
            }
        }

        if stop.is_cancelled() {
            return;
        }
        let Some(host) = host_weak.upgrade() else {
            return;
        };
        match HostPermission::load(route_path.clone()) {
            Ok(permission) => {
                let digest = permission.digest();
                let http = host.configured_routes_http_server();
                match ConfiguredRoutes::start(
                    permission,
                    &mode,
                    &node_id,
                    &endpoint,
                    &tls,
                    Arc::new(http),
                    hints.clone(),
                ) {
                    Ok(Some(routes)) => {
                        tracing::info!("Reloaded Computer route Host configuration");
                        state = Some(RouteConfigState::Loaded(digest));
                        current_routes = Some(routes);
                        if !native_allowed {
                            host.clear_unconfigured_failure();
                            host.registration_failures.send_if_modified(|failure| {
                                if failure
                                    .as_ref()
                                    .is_some_and(|e| e.code == ErrorCode::InvalidRequest)
                                {
                                    *failure = None;
                                    true
                                } else {
                                    false
                                }
                            });
                        }
                    }
                    Ok(None) => {
                        tracing::info!(
                            native_allowed,
                            "Computer route Host configuration disables restricted listeners"
                        );
                        state = Some(RouteConfigState::Loaded(digest));
                        if !native_allowed {
                            let error = TalosError::new(
                                ErrorCode::ServiceUnavailable,
                                CLOUDFLARE_UNCONFIGURED_MESSAGE,
                            );
                            host.registration_failures
                                .send_replace(Some(error.to_api_error()));
                        }
                    }
                    Err(error) => {
                        if state != Some(RouteConfigState::InvalidSettings(digest)) {
                            talos_logging::report_error(&error);
                            if !native_allowed {
                                host.registration_failures
                                    .send_replace(Some(error.to_api_error()));
                            }
                            state = Some(RouteConfigState::InvalidSettings(digest));
                        }
                    }
                }
            }
            Err(error) => {
                let missing = std::fs::symlink_metadata(&route_path)
                    .is_err_and(|e| e.kind() == ErrorKind::NotFound);
                let next_state = if missing {
                    RouteConfigState::Missing
                } else {
                    RouteConfigState::InvalidFile
                };
                if state.as_ref() != Some(&next_state) {
                    if missing && native_allowed {
                        tracing::info!(
                            "LAN Direct route configuration removed; keeping Native remote relay active"
                        );
                    } else {
                        talos_logging::report_error(&error);
                        if !native_allowed {
                            host.registration_failures
                                .send_replace(Some(error.to_api_error()));
                        }
                    }
                    state = Some(next_state);
                }
            }
        }
    }
}

#[cfg(feature = "relay-client")]
mod relay_recovery;
