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
            native_wss_allowed, negotiate_and_pin_capabilities, routes_pilot_enabled,
            PinnedCapabilityGuard,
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
        let active = task
            .as_ref()
            .is_some_and(|relay| !relay.stop.is_cancelled() && !relay.handle.is_finished());
        let pilot = routes_pilot_enabled();
        if active && !pilot {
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
        let active = active
            && task
                .as_ref()
                .is_some_and(|relay| relay.permission == permission);
        let (mode, pilot_guard) = if pilot {
            let policy = ClientNegotiationPolicy::v1_remote(true, true);
            let previous = pinned.lock().expect("pinned route mode lock").clone();
            match negotiate_and_pin_capabilities(&endpoint, &tls, &policy, &pinned).await {
                Ok(mode) => {
                    if active && previous.as_ref() == Some(&mode) {
                        return Ok(());
                    }
                    (mode, Some(PinnedCapabilityGuard { policy, pinned }))
                }
                Err(error) => {
                    Self::retire_transport(&mut task).await;
                    talos_logging::report_error(&error);
                    self.registration_failures
                        .send_replace(Some(error.to_api_error()));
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
            let http = talos_gateway_http::HttpServer::new(
                self.gateway.clone(),
                self.auth_service.clone(),
                self.config.clone(),
                "127.0.0.1",
                0,
            )
            .with_routes(crate::product_capability_routes(self.runtime_policy));
            crate::route_host::configured::ConfiguredRoutes::start(
                file,
                &mode,
                &node_id,
                &endpoint,
                &tls,
                Arc::new(http),
                hints,
            )?
        } else {
            None
        };
        #[cfg(not(unix))]
        {
            let _ = hints;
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
            const UNCONFIGURED: &str = "Cloudflare Tunnel is unavailable. Configure TALOS_CONNECTIONS_ROUTE_HOST_FILE for this Computer.";
            if !configured {
                let error = TalosError::new(ErrorCode::ServiceUnavailable, UNCONFIGURED);
                self.registration_failures
                    .send_replace(Some(error.to_api_error()));
                return Err(error);
            }
            self.registration_failures.send_if_modified(|failure| {
                if failure
                    .as_ref()
                    .is_some_and(|error| error.message == UNCONFIGURED)
                {
                    *failure = None;
                    true
                } else {
                    false
                }
            });
        }
        let native = native_wss_allowed(&mode).then(|| {
            crate::relay_host::spawn_with_failures_and_pilot_guard(
                endpoint,
                tls,
                leases.clone(),
                self.product_router.clone(),
                Some(talos_gateway_http::relay::desktop_media_handler(
                    self.gateway.clone(),
                )),
                Some(self.registration_failures.clone()),
                pilot_guard,
                stop.clone(),
            )
        });
        #[cfg(unix)]
        if let Some(routes) = routes {
            let cancel = stop.clone();
            let handle = tokio::spawn(async move {
                let route_task = routes.run(leases, cancel.clone());
                tokio::pin!(route_task);
                if let Some(mut relay) = native {
                    tokio::select! {
                        _ = &mut relay => {
                            cancel.cancel();
                            route_task.await;
                        }
                        _ = &mut route_task => {
                            cancel.cancel();
                            let _ = relay.await;
                        }
                    }
                } else {
                    route_task.await;
                }
            });
            *task = Some(ProductRelayTask {
                handle,
                stop,
                permission,
            });
            return Ok(());
        }
        *task = native.map(|handle| ProductRelayTask {
            handle,
            stop,
            #[cfg(unix)]
            permission,
        });
        Ok(())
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
