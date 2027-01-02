//! Concrete production restricted HTTPS listeners for LAN Direct and Tunnel
//! ingress, mounting strictly `HttpServer::restricted_remote_router` with
//! `RouteIngressBinding::to_restricted_ingress_config` and
//! `RouteHostHandle::ingress_authority`.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex as StdMutex};

use async_trait::async_trait;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_gateway_http::HttpServer;
use talos_types::computer_routes::{RouteBindingActivity, RouteKind};
use tokio::sync::Mutex;

use crate::connector_supervisor::{
    RestrictedListenerController, RestrictedListenerStatus, TunnelListenerTarget,
};

use super::authority::{HostRouteIngressAuthority, RouteIngressBinding};
use super::listener::{
    format_https_origin_addr, format_https_origin_host, validate_approved_listener_addr,
    DirectPublicationConfig, RestrictedHttpsListener, RestrictedHttpsListenerConfig,
    RestrictedTlsIdentity,
};
use super::RouteHostHandle;

/// Explicit LAN Direct listener configuration bound to an approved private LAN interface.
#[derive(Debug, Clone)]
pub struct DirectListenerSpec {
    pub bind_addr: SocketAddr,
    pub tls_identity: RestrictedTlsIdentity,
    pub publication: DirectPublicationConfig,
    pub allowed_origins: Vec<String>,
}

/// Explicit loopback-only Tunnel listener configuration (never a LAN interface).
#[derive(Debug, Clone)]
pub struct TunnelListenerSpec {
    pub bind_addr: SocketAddr,
    pub tls_identity: RestrictedTlsIdentity,
    pub allowed_origins: Vec<String>,
}

struct ActiveDirect {
    host_incarnation: String,
    listener: RestrictedHttpsListener,
    authority: Arc<StdMutex<Option<Arc<HostRouteIngressAuthority>>>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TunnelBindingKey {
    host_incarnation: String,
    allocation_id: String,
    binding_revision: u64,
    origin: String,
}

struct ActiveTunnel {
    key: TunnelBindingKey,
    listener: RestrictedHttpsListener,
    authority: Arc<StdMutex<Option<Arc<HostRouteIngressAuthority>>>>,
}

/// Safe concrete [`RestrictedListenerController`] owning an optional private-LAN
/// Direct listener and a separate loopback-only Tunnel listener.
///
/// Mounts strictly `HttpServer::restricted_remote_router` and never accepts an
/// arbitrary caller-supplied `Router`.
pub struct RestrictedGatewayListeners {
    computer_id: String,
    http_server: Arc<HttpServer>,
    route_host: Arc<RouteHostHandle>,
    direct_spec: Option<DirectListenerSpec>,
    tunnel_spec: Option<TunnelListenerSpec>,
    direct: Mutex<Option<ActiveDirect>>,
    tunnel: Mutex<Option<ActiveTunnel>>,
}

impl RestrictedGatewayListeners {
    pub fn new(
        computer_id: impl Into<String>,
        http_server: Arc<HttpServer>,
        route_host: Arc<RouteHostHandle>,
        direct_spec: Option<DirectListenerSpec>,
        tunnel_spec: Option<TunnelListenerSpec>,
    ) -> TalosResult<Self> {
        let computer_id = computer_id.into();
        if computer_id.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "RestrictedGatewayListeners requires a non-empty computerId.",
            ));
        }
        if direct_spec.is_none() && tunnel_spec.is_none() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "RestrictedGatewayListeners requires at least one Direct or Tunnel listener spec.",
            ));
        }
        if let Some(direct) = &direct_spec {
            validate_approved_listener_addr(direct.bind_addr, true)?;
            if direct.publication.host_key_ref != route_host.host_key_ref() {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "DirectPublicationConfig.host_key_ref must match the active HostProofSigner.",
                ));
            }
            let _ =
                RestrictedHttpsListenerConfig::new(direct.bind_addr, direct.tls_identity.clone())?
                    .with_direct_publication(direct.publication.clone())?;
        }
        if let Some(tunnel) = &tunnel_spec {
            if !tunnel.bind_addr.ip().is_loopback() {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Tunnel restricted listener must bind explicitly to a loopback interface.",
                ));
            }
            let _ =
                RestrictedHttpsListenerConfig::new(tunnel.bind_addr, tunnel.tls_identity.clone())?;
        }

        Ok(Self {
            computer_id,
            http_server,
            route_host,
            direct_spec,
            tunnel_spec,
            direct: Mutex::new(None),
            tunnel: Mutex::new(None),
        })
    }

    #[cfg(unix)]
    pub(super) fn matches_tunnel(&self, host: &Arc<RouteHostHandle>, target: &str) -> bool {
        Arc::ptr_eq(host, &self.route_host)
            && self.tunnel_spec.as_ref().is_some_and(|spec| {
                spec.bind_addr.port() != 0 && format_https_origin_addr(spec.bind_addr) == target
            })
    }

    #[cfg(unix)]
    pub(super) fn computer_id(&self) -> &str {
        &self.computer_id
    }

    pub fn has_direct_listener(&self) -> bool {
        self.direct_spec.is_some()
    }

    pub async fn direct_bound_addr(&self) -> Option<SocketAddr> {
        let guard = self.direct.lock().await;
        match guard.as_ref() {
            Some(active) => active.listener.bound_addr().await,
            None => None,
        }
    }

    pub async fn tunnel_bound_addr(&self) -> Option<SocketAddr> {
        let guard = self.tunnel.lock().await;
        match guard.as_ref() {
            Some(active) => active.listener.bound_addr().await,
            None => None,
        }
    }

    async fn stop_direct_locked(slot: &mut Option<ActiveDirect>) -> TalosResult<()> {
        if let Some(active) = slot.take() {
            if let Ok(mut guard) = active.authority.lock() {
                if let Some(auth) = guard.take() {
                    auth.retire_binding();
                }
            }
            active.listener.stop().await?;
        }
        Ok(())
    }

    async fn stop_tunnel_locked(slot: &mut Option<ActiveTunnel>) -> TalosResult<()> {
        if let Some(active) = slot.take() {
            if let Ok(mut guard) = active.authority.lock() {
                if let Some(auth) = guard.take() {
                    auth.retire_binding();
                }
            }
            active.listener.stop().await?;
        }
        Ok(())
    }
}

#[async_trait]
impl RestrictedListenerController for RestrictedGatewayListeners {
    async fn ensure_running(
        &self,
        host_incarnation: &str,
        lease_expires_at: i64,
    ) -> TalosResult<RestrictedListenerStatus> {
        let Some(spec) = &self.direct_spec else {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "LAN Direct restricted listener is not configured.",
            ));
        };

        let mut guard = self.direct.lock().await;
        if let Some(active) = guard.as_ref() {
            if active.host_incarnation == host_incarnation {
                return active
                    .listener
                    .ensure_running(host_incarnation, lease_expires_at)
                    .await;
            }
            Self::stop_direct_locked(&mut guard).await?;
        }

        let listener_config =
            RestrictedHttpsListenerConfig::new(spec.bind_addr, spec.tls_identity.clone())?
                .with_direct_publication(spec.publication.clone())?;
        let computer_id = self.computer_id.clone();
        let http_server = Arc::clone(&self.http_server);
        let route_host = Arc::clone(&self.route_host);
        let publication = spec.publication.clone();
        let allowed_origins = spec.allowed_origins.clone();
        let authority_slot: Arc<StdMutex<Option<Arc<HostRouteIngressAuthority>>>> =
            Arc::new(StdMutex::new(None));
        let authority_capture = Arc::clone(&authority_slot);

        let listener = RestrictedHttpsListener::new(
            listener_config,
            Arc::new(move |incarnation, bound_addr| {
                let origin = match &publication.advertised_host {
                    Some(host) => format_https_origin_host(host, bound_addr.port()),
                    None => format_https_origin_addr(bound_addr),
                };
                let binding = RouteIngressBinding {
                    computer_id: computer_id.clone(),
                    host_incarnation: incarnation.to_owned(),
                    route_id: publication.route_id.clone(),
                    route_kind: RouteKind::Direct,
                    origin,
                    binding_revision: publication.listener_revision,
                };
                let ingress_config =
                    binding.to_restricted_ingress_config(allowed_origins.clone())?;
                let authority = route_host.ingress_authority(binding)?;
                *authority_capture.lock().expect("direct authority slot") =
                    Some(Arc::clone(&authority));
                http_server.restricted_remote_router(ingress_config, authority)
            }),
        )?;

        let status = listener
            .ensure_running(host_incarnation, lease_expires_at)
            .await?;
        *guard = Some(ActiveDirect {
            host_incarnation: host_incarnation.to_owned(),
            listener,
            authority: authority_slot,
        });
        Ok(status)
    }

    async fn ensure_tunnel_running(
        &self,
        target: TunnelListenerTarget,
    ) -> TalosResult<RestrictedListenerStatus> {
        let Some(spec) = &self.tunnel_spec else {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Tunnel restricted loopback listener is not configured.",
            ));
        };

        let key = TunnelBindingKey {
            host_incarnation: target.host_incarnation.clone(),
            allocation_id: target.allocation_id.clone(),
            binding_revision: target.binding_revision,
            origin: target.origin.clone(),
        };

        let mut tunnel_guard = self.tunnel.lock().await;
        let tunnel_status = if let Some(active) = tunnel_guard.as_ref() {
            if active.key == key {
                active
                    .listener
                    .ensure_running(&target.host_incarnation, target.lease_expires_at)
                    .await?
            } else {
                Self::stop_tunnel_locked(&mut tunnel_guard).await?;
                start_tunnel_listener(
                    &self.computer_id,
                    &self.http_server,
                    &self.route_host,
                    spec,
                    &target,
                    key,
                    &mut tunnel_guard,
                )
                .await?
            }
        } else {
            start_tunnel_listener(
                &self.computer_id,
                &self.http_server,
                &self.route_host,
                spec,
                &target,
                key,
                &mut tunnel_guard,
            )
            .await?
        };
        drop(tunnel_guard);

        let direct_endpoint = match self.direct.lock().await.as_ref() {
            Some(direct) => direct
                .listener
                .status()
                .await
                .and_then(|s| s.direct_endpoint),
            None => None,
        };
        Ok(RestrictedListenerStatus {
            local_target: tunnel_status.local_target,
            direct_endpoint,
        })
    }

    async fn stop_tunnel(&self) -> TalosResult<()> {
        let mut guard = self.tunnel.lock().await;
        Self::stop_tunnel_locked(&mut guard).await
    }

    async fn fence_tunnel_admissions(
        &self,
        allocation_id: &str,
        binding_revision: u64,
    ) -> TalosResult<Option<RouteBindingActivity>> {
        let guard = self.tunnel.lock().await;
        let Some(active) = guard.as_ref().filter(|a| {
            a.key.allocation_id == allocation_id && a.key.binding_revision == binding_revision
        }) else {
            return Ok(None);
        };
        let authority = active
            .authority
            .lock()
            .expect("tunnel authority slot")
            .clone();
        Ok(authority.and_then(|auth| {
            auth.fence_admissions_and_sample_activity(allocation_id, binding_revision)
        }))
    }

    async fn unfence_tunnel_admissions(
        &self,
        allocation_id: &str,
        binding_revision: u64,
    ) -> TalosResult<bool> {
        let guard = self.tunnel.lock().await;
        let Some(active) = guard.as_ref().filter(|a| {
            a.key.allocation_id == allocation_id && a.key.binding_revision == binding_revision
        }) else {
            return Ok(false);
        };
        if active.listener.status().await.is_none() {
            return Ok(false);
        }
        let authority = active
            .authority
            .lock()
            .expect("tunnel authority slot")
            .clone();
        Ok(authority.is_some_and(|auth| auth.unfence_admissions(allocation_id, binding_revision)))
    }

    async fn tunnel_binding_activity(
        &self,
        allocation_id: &str,
        binding_revision: u64,
    ) -> TalosResult<Option<RouteBindingActivity>> {
        let guard = self.tunnel.lock().await;
        let Some(active) = guard.as_ref().filter(|a| {
            a.key.allocation_id == allocation_id && a.key.binding_revision == binding_revision
        }) else {
            return Ok(None);
        };
        let authority = active
            .authority
            .lock()
            .expect("tunnel authority slot")
            .clone();
        Ok(authority.map(|auth| {
            auth.registry()
                .binding_activity(allocation_id, RouteKind::Tunnel, binding_revision)
        }))
    }

    async fn status(&self) -> Option<RestrictedListenerStatus> {
        let direct_status = match self.direct.lock().await.as_ref() {
            Some(active) => active.listener.status().await,
            None => None,
        };
        let tunnel_status = match self.tunnel.lock().await.as_ref() {
            Some(active) => active.listener.status().await,
            None => None,
        };
        match (tunnel_status, direct_status) {
            (Some(tunnel), direct) => Some(RestrictedListenerStatus {
                local_target: tunnel.local_target,
                direct_endpoint: direct.and_then(|d| d.direct_endpoint),
            }),
            (None, Some(direct)) => Some(direct),
            (None, None) => None,
        }
    }

    async fn stop(&self) -> TalosResult<()> {
        let mut tunnel_guard = self.tunnel.lock().await;
        let tunnel_res = Self::stop_tunnel_locked(&mut tunnel_guard).await;
        drop(tunnel_guard);

        let mut direct_guard = self.direct.lock().await;
        let direct_res = Self::stop_direct_locked(&mut direct_guard).await;
        drop(direct_guard);

        tunnel_res.and(direct_res)
    }
}

async fn start_tunnel_listener(
    computer_id: &str,
    http_server: &Arc<HttpServer>,
    route_host: &Arc<RouteHostHandle>,
    spec: &TunnelListenerSpec,
    target: &TunnelListenerTarget,
    key: TunnelBindingKey,
    slot: &mut Option<ActiveTunnel>,
) -> TalosResult<RestrictedListenerStatus> {
    let listener_config =
        RestrictedHttpsListenerConfig::new(spec.bind_addr, spec.tls_identity.clone())?;
    let computer_id = computer_id.to_owned();
    let http_server = Arc::clone(http_server);
    let route_host = Arc::clone(route_host);
    let allocation_id = target.allocation_id.clone();
    let binding_revision = target.binding_revision;
    let origin = target.origin.clone();
    let allowed_origins = spec.allowed_origins.clone();
    let authority_slot: Arc<StdMutex<Option<Arc<HostRouteIngressAuthority>>>> =
        Arc::new(StdMutex::new(None));
    let authority_capture = Arc::clone(&authority_slot);

    let listener = RestrictedHttpsListener::new(
        listener_config,
        Arc::new(move |incarnation, _bound_addr| {
            let binding = RouteIngressBinding {
                computer_id: computer_id.clone(),
                host_incarnation: incarnation.to_owned(),
                route_id: allocation_id.clone(),
                route_kind: RouteKind::Tunnel,
                origin: origin.clone(),
                binding_revision,
            };
            let ingress_config = binding.to_restricted_ingress_config(allowed_origins.clone())?;
            let authority = route_host.ingress_authority(binding)?;
            *authority_capture.lock().expect("tunnel authority slot") =
                Some(Arc::clone(&authority));
            http_server.restricted_remote_router(ingress_config, authority)
        }),
    )?;

    let status = listener
        .ensure_running(&target.host_incarnation, target.lease_expires_at)
        .await?;
    *slot = Some(ActiveTunnel {
        key,
        listener,
        authority: authority_slot,
    });
    Ok(status)
}
