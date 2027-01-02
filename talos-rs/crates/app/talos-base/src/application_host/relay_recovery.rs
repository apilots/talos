use super::*;
impl ApplicationHost {
    #[cfg(feature = "relay-client")]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn spawn_supervised_transport(
        &self,
        endpoint: String,
        tls: crate::connections_session::RelayTlsTrust,
        node_id: String,
        mode: talos_types::computer_routes::NegotiatedRouteMode,
        pilot_guard: Option<crate::connector_supervisor::PinnedCapabilityGuard>,
        leases: tokio::sync::watch::Receiver<
            Option<crate::connections_session::ConnectionLeaseUpdate>,
        >,
        hints: tokio::sync::watch::Receiver<Option<u64>>,
        #[cfg(unix)] permission: Option<crate::route_host::configured::HostPermission>,
        #[cfg(unix)] routes: Option<crate::route_host::configured::ConfiguredRoutes>,
        stop: tokio_util::sync::CancellationToken,
    ) -> Option<tokio::task::JoinHandle<()>> {
        use crate::connector_supervisor::native_wss_allowed;
        use talos_types::computer_routes::NegotiatedRouteMode;

        let native_allowed = native_wss_allowed(&mode);
        let relay_stop = stop.child_token();
        let native = native_allowed.then(|| {
            crate::relay_host::spawn_with_failures_and_pilot_guard(
                endpoint.clone(),
                tls.clone(),
                leases.clone(),
                self.product_router.clone(),
                Some(talos_gateway_http::relay::desktop_media_handler(
                    self.gateway.clone(),
                )),
                Some(self.registration_failures.clone()),
                pilot_guard,
                relay_stop.clone(),
            )
        });
        #[cfg(unix)]
        let should_supervise_routes = routes.is_some()
            || (permission.is_some()
                && matches!(
                    mode,
                    NegotiatedRouteMode::RouteAware {
                        lan_direct_version: Some(_),
                        ..
                    }
                ));
        #[cfg(unix)]
        if should_supervise_routes {
            let route_stop = stop.child_token();
            let host = self.self_weak.clone();
            let route_path = permission
                .as_ref()
                .map(|p| p.path().to_path_buf())
                .expect("route permission path");
            let route_supervisor = supervise_configured_routes(
                host,
                route_path,
                permission,
                routes,
                mode,
                node_id,
                endpoint,
                tls,
                leases,
                hints,
                native_allowed,
                route_stop.clone(),
            );
            return Some(tokio::spawn(async move {
                tokio::pin!(route_supervisor);
                if let Some(mut relay) = native {
                    // Paired LAN Direct is optional in Native mode: a LAN route exit
                    // (config rotation, LAN disable or withdrawn file) must NEVER cancel
                    // the Native remote relay.
                    let mut routes_done = false;
                    loop {
                        tokio::select! {
                            _ = stop.cancelled() => {
                                relay_stop.cancel();
                                route_stop.cancel();
                                let _ = relay.await;
                                if !routes_done {
                                    route_supervisor.await;
                                }
                                break;
                            }
                            _ = &mut relay => {
                                route_stop.cancel();
                                if !routes_done {
                                    route_supervisor.await;
                                }
                                break;
                            }
                            _ = &mut route_supervisor, if !routes_done => {
                                routes_done = true;
                            }
                        }
                    }
                } else {
                    tokio::select! {
                        _ = stop.cancelled() => {
                            route_stop.cancel();
                            route_supervisor.await;
                        }
                        _ = &mut route_supervisor => {}
                    }
                }
            }));
        }
        #[cfg(not(unix))]
        let _ = (node_id, hints);
        native
    }

    #[cfg(feature = "relay-client")]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn spawn_product_relay_recovery(
        &self,
        node_id: String,
        policy: talos_types::computer_routes::ClientNegotiationPolicy,
        pinned: crate::connector_supervisor::PinnedRouteModeSlot,
        mut leases: tokio::sync::watch::Receiver<
            Option<crate::connections_session::ConnectionLeaseUpdate>,
        >,
        hints: tokio::sync::watch::Receiver<Option<u64>>,
        route_file: Option<std::path::PathBuf>,
        stop: tokio_util::sync::CancellationToken,
    ) -> tokio::task::JoinHandle<()> {
        use crate::connector_supervisor::{
            is_transient_discovery_error, native_wss_allowed, negotiate_and_pin_capabilities,
            PinnedCapabilityGuard,
        };
        use talos_types::computer_routes::NegotiatedRouteMode;

        let host_weak = self.self_weak.clone();
        tokio::spawn(async move {
            let mut backoff_ms: u64 = 1000;
            loop {
                let delay = std::time::Duration::from_millis(backoff_ms);
                tokio::select! {
                    biased;
                    _ = stop.cancelled() => return,
                    changed = leases.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        leases.borrow_and_update();
                    }
                    _ = tokio::time::sleep(delay) => {}
                }
                if stop.is_cancelled() {
                    return;
                }
                let Some(host) = host_weak.upgrade() else {
                    return;
                };
                // Re-validate local trust and registration settings on every attempt.
                // Invalid trust settings fail closed immediately without further retries.
                let (endpoint, tls) = match host.reload_relay_trust(&node_id) {
                    Ok(Some(pair)) => pair,
                    Ok(None) => return,
                    Err(error) => {
                        talos_logging::report_error(&error);
                        host.registration_failures
                            .send_replace(Some(error.to_api_error()));
                        return;
                    }
                };
                #[cfg(unix)]
                let permission = match route_file
                    .as_ref()
                    .map(|path| crate::route_host::configured::HostPermission::load(path.clone()))
                    .transpose()
                {
                    Ok(value) => value,
                    Err(error) => {
                        talos_logging::report_error(&error);
                        host.registration_failures
                            .send_replace(Some(error.to_api_error()));
                        return;
                    }
                };
                let negotiated = tokio::select! {
                    biased;
                    _ = stop.cancelled() => return,
                    res = negotiate_and_pin_capabilities(&endpoint, &tls, &policy, &pinned) => res,
                };
                let mode = match negotiated {
                    Ok(mode) => mode,
                    Err(error) if is_transient_discovery_error(&error) => {
                        talos_logging::report_error(&error);
                        host.registration_failures
                            .send_replace(Some(error.to_api_error()));
                        backoff_ms = (backoff_ms * 2).min(5000);
                        continue;
                    }
                    Err(error) => {
                        talos_logging::report_error(&error);
                        host.registration_failures
                            .send_replace(Some(error.to_api_error()));
                        return;
                    }
                };
                #[cfg(unix)]
                let routes = if let Some(file) = permission.clone() {
                    let http = host.configured_routes_http_server();
                    match crate::route_host::configured::ConfiguredRoutes::start(
                        file,
                        &mode,
                        &node_id,
                        &endpoint,
                        &tls,
                        Arc::new(http),
                        hints.clone(),
                    ) {
                        Ok(routes) => routes,
                        Err(error) => {
                            talos_logging::report_error(&error);
                            host.registration_failures
                                .send_replace(Some(error.to_api_error()));
                            return;
                        }
                    }
                } else {
                    None
                };
                #[cfg(not(unix))]
                if route_file.is_some() {
                    let error = TalosError::new(
                        ErrorCode::InvalidRequest,
                        "Restricted Host credentials require Unix file permissions.",
                    );
                    talos_logging::report_error(&error);
                    host.registration_failures
                        .send_replace(Some(error.to_api_error()));
                    return;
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
                        host.registration_failures
                            .send_replace(Some(error.to_api_error()));
                        return;
                    }
                    host.clear_unconfigured_failure();
                }
                host.clear_transient_discovery_failure();
                let pilot_guard = Some(PinnedCapabilityGuard { policy, pinned });
                let handle = host.spawn_supervised_transport(
                    endpoint,
                    tls,
                    node_id,
                    mode,
                    pilot_guard,
                    leases,
                    hints,
                    #[cfg(unix)]
                    permission,
                    #[cfg(unix)]
                    routes,
                    stop.clone(),
                );
                drop(host);
                if let Some(handle) = handle {
                    let _ = handle.await;
                }
                return;
            }
        })
    }

    #[cfg(feature = "relay-client")]
    pub(super) fn reload_relay_trust(
        &self,
        node_id: &str,
    ) -> TalosResult<Option<(String, crate::connections_session::RelayTlsTrust)>> {
        let config = self.config.reload()?;
        let Some(runner) = config.connections.registration else {
            return Ok(None);
        };
        if runner.node_id != node_id {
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
        Ok(Some((endpoint, tls)))
    }
}
