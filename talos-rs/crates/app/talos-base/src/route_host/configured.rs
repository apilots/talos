//! Explicit operator-owned Host settings for one Control origin, Computer and owner.
//! Keys and certificates are DER files. Only the verified lease may enable ingress.

use crate::owned_file::read_owned;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde::Deserialize;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_gateway_http::HttpServer;
use talos_types::computer_routes::{NegotiatedRouteMode, PublicForwarderKind, RouteOperation};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use super::{
    derive_host_key_ref, CloudflaredConfig, DevicePublicKeyStore, DirectListenerSpec,
    DirectPublicationConfig, Ed25519DeviceProofVerifier, Ed25519HostProofSigner,
    InMemoryDeviceKeyStore, PilotHostSupervisor, RestrictedGatewayListeners, RestrictedTlsIdentity,
    RouteControlClient, RouteHostHandle, TunnelListenerSpec,
};
use crate::connections_session::{ConnectionLeaseUpdate, RelayTlsTrust};
use crate::connector_supervisor::{
    ManagedConnectorController, ManagedConnectorStatus, ManagedConnectorTarget,
};
use crate::remote_sessions::HostAuthorityContext;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Settings {
    control_origin: String,
    computer_id: String,
    owner_user_id: String,
    host_signing_key_file: PathBuf,
    #[serde(default)]
    devices: Vec<Device>,
    allowed_origins: Vec<String>,
    direct: Option<Direct>,
    tunnel: Option<Tunnel>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Device {
    device_key_id: String,
    public_key: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Identity {
    certificate_chain_files: Vec<PathBuf>,
    private_key_file: PathBuf,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Direct {
    bind_addr: SocketAddr,
    tls: Identity,
    listener_revision: u64,
    advertised_host: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Tunnel {
    zone_name: String,
    origin_port: u16,
    tls: Identity,
    binary_path: PathBuf,
    binary_sha256: String,
}

fn invalid() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "Invalid or unsafe Computer route Host configuration or key material.",
    )
}

impl Identity {
    fn load(self) -> TalosResult<RestrictedTlsIdentity> {
        if self.certificate_chain_files.len() > 10 {
            return Err(invalid());
        }
        RestrictedTlsIdentity::from_der(
            self.certificate_chain_files
                .iter()
                .map(|file| read_owned(file, false))
                .collect::<TalosResult<_>>()?,
            read_owned(&self.private_key_file, true)?,
        )
    }
}

fn approved_devices(devices: Vec<Device>) -> TalosResult<Arc<InMemoryDeviceKeyStore>> {
    let store = Arc::new(InMemoryDeviceKeyStore::new());
    for device in devices {
        let id = device.device_key_id;
        if store.public_key_for_device(&id).is_some() {
            return Err(invalid());
        }
        store.register_base64url_key(&id, &device.public_key)?;
        if derive_host_key_ref(&store.public_key_for_device(&id).ok_or_else(invalid)?) != id {
            return Err(invalid());
        }
    }
    Ok(store)
}

impl Tunnel {
    fn load(
        self,
        allowed_origins: Vec<String>,
    ) -> TalosResult<(TunnelListenerSpec, (CloudflaredConfig, String))> {
        let mut digest = [0u8; 32];
        if self.binary_sha256.len() != 64 || !self.binary_sha256.is_ascii() {
            return Err(invalid());
        }
        for (idx, byte) in digest.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&self.binary_sha256[2 * idx..2 * idx + 2], 16)
                .map_err(|_| invalid())?;
        }
        let bind_addr = SocketAddr::from(([127, 0, 0, 1], self.origin_port));
        let spec = TunnelListenerSpec {
            bind_addr,
            tls_identity: self.tls.load()?,
            allowed_origins,
        };
        let config = CloudflaredConfig {
            binary_path: self.binary_path,
            binary_sha256: digest,
            local_target: format!("https://{bind_addr}"),
            startup_timeout: Duration::from_secs(20),
            stop_timeout: Duration::from_secs(5),
        };
        Ok((spec, (config, self.zone_name)))
    }
}

/// Native deployments cannot start an external connector, even on a malformed command.
struct DirectOnly;

#[async_trait]
impl ManagedConnectorController for DirectOnly {
    async fn start(&self, _: ManagedConnectorTarget) -> TalosResult<ManagedConnectorStatus> {
        Err(invalid())
    }
    async fn stop(&self) -> TalosResult<()> {
        Ok(())
    }
    async fn status(&self) -> Option<ManagedConnectorStatus> {
        None
    }
}

/// Recheck explicit permission on registration refresh and during idle periods.
/// A changed, missing or unsafe file retires the previous restricted listeners.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct HostPermission {
    path: PathBuf,
    digest: [u8; 32],
}

impl HostPermission {
    pub(crate) fn load(path: PathBuf) -> TalosResult<Self> {
        let digest = super::sha256_bytes(&read_owned(&path, true)?);
        Ok(Self { path, digest })
    }

    pub(crate) fn path(&self) -> &std::path::Path {
        &self.path
    }

    pub(crate) fn digest(&self) -> [u8; 32] {
        self.digest
    }

    fn read(&self) -> TalosResult<Vec<u8>> {
        let bytes = read_owned(&self.path, true)?;
        if super::sha256_bytes(&bytes) != self.digest {
            return Err(invalid());
        }
        Ok(bytes)
    }
}

pub(crate) struct ConfiguredRoutes {
    permission: HostPermission,
    owner: String,
    computer: String,
    supervisor: PilotHostSupervisor,
    scoped: watch::Sender<Option<ConnectionLeaseUpdate>>,
}

impl ConfiguredRoutes {
    pub(crate) fn start(
        permission: HostPermission,
        mode: &NegotiatedRouteMode,
        computer: &str,
        endpoint: &str,
        trust: &RelayTlsTrust,
        http: Arc<HttpServer>,
        hints: watch::Receiver<Option<u64>>,
    ) -> TalosResult<Option<Self>> {
        let NegotiatedRouteMode::RouteAware {
            public_forwarder,
            lan_direct_version,
            ..
        } = mode
        else {
            return Ok(None);
        };
        let settings: Settings =
            serde_json::from_slice(&permission.read()?).map_err(|_| invalid())?;
        let control = Arc::new(RouteControlClient::new(endpoint, trust.ca_pem())?);
        if settings.control_origin != control.base_url()
            || settings.computer_id != computer
            || settings.owner_user_id.trim().is_empty()
        {
            return Err(invalid());
        }
        let tunnel = match public_forwarder {
            PublicForwarderKind::Cloudflare => Some(
                settings
                    .tunnel
                    .ok_or_else(invalid)?
                    .load(settings.allowed_origins.clone())?,
            ),
            PublicForwarderKind::Native => None,
        };
        let direct = settings.direct.filter(|_| lan_direct_version.is_some());
        if direct.is_none() && tunnel.is_none() {
            return Ok(None);
        }
        let signer = Ed25519HostProofSigner::from_pkcs8(&read_owned(
            &settings.host_signing_key_file,
            true,
        )?)?;
        let verifier = Ed25519DeviceProofVerifier::new(approved_devices(settings.devices)?);
        // The first verified route-state response supplies incarnation, epoch and lease.
        let host = Arc::new(RouteHostHandle::start(
            HostAuthorityContext {
                computer_id: computer.to_owned(),
                host_incarnation: String::new(),
                authority_epoch: String::new(),
                deployment_revision: 0,
                lease: None,
            },
            control,
            Arc::new(signer),
            Arc::new(verifier),
            Default::default(),
            Default::default(),
        ));
        let direct = direct
            .map(|direct| -> TalosResult<_> {
                if direct.bind_addr.port() == 0 || direct.listener_revision == 0 {
                    return Err(invalid());
                }
                Ok(DirectListenerSpec {
                    bind_addr: direct.bind_addr,
                    tls_identity: direct.tls.load()?,
                    allowed_origins: settings.allowed_origins,
                    publication: DirectPublicationConfig {
                        route_id: format!("direct:{computer}"),
                        host_key_ref: host.host_key_ref().to_owned(),
                        listener_revision: direct.listener_revision,
                        advertised_host: direct.advertised_host,
                        capabilities: RouteOperation::SUPPORTED.to_vec(),
                    },
                })
            })
            .transpose()?;
        let (listener, connector) = tunnel.unzip();
        let listeners = Arc::new(RestrictedGatewayListeners::new(
            computer,
            http,
            host.clone(),
            direct,
            listener,
        )?);
        let (scoped, leases) = watch::channel(None);
        let supervisor = match connector {
            Some((config, zone)) => {
                host.start_cloudflared_supervisor(leases, hints, listeners, config, zone)?
            }
            None => host.start_pilot_supervisor(
                PublicForwarderKind::Native,
                leases,
                hints,
                listeners,
                Arc::new(DirectOnly),
            ),
        };
        Ok(Some(Self {
            permission,
            owner: settings.owner_user_id,
            computer: settings.computer_id,
            supervisor,
            scoped,
        }))
    }

    pub(crate) async fn run(
        self,
        mut registration: watch::Receiver<Option<ConnectionLeaseUpdate>>,
        stop: CancellationToken,
    ) {
        let mut check = tokio::time::interval(Duration::from_secs(5));
        check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut last = std::time::SystemTime::now();
        'registration: while !stop.is_cancelled() {
            let lease = registration.borrow_and_update().clone();
            if lease.as_ref().is_some_and(|current| {
                current.owner_user_id != self.owner || current.auth.node_id != self.computer
            }) {
                tracing::warn!("Computer routes stopped because the registration identity changed");
                break;
            }
            let changed = self
                .scoped
                .borrow()
                .as_ref()
                .is_some_and(|old| lease.as_ref().is_none_or(|new| old.auth != new.auth));
            if changed {
                self.supervisor.supervisor().notify_wake();
                self.supervisor.route_host().update_lease(None);
            }
            self.scoped.send_replace(lease);
            loop {
                tokio::select! {
                    biased;
                    _ = stop.cancelled() => break 'registration,
                    _ = check.tick() => {
                        if self.permission.read().is_err() {
                            tracing::warn!("Retiring changed or withdrawn Computer route permissions");
                            break 'registration;
                        }
                        if last.elapsed().map_or(true, |gap| gap > Duration::from_secs(10)) {
                            self.supervisor.supervisor().notify_wake();
                        }
                        last = std::time::SystemTime::now();
                    }
                    changed = registration.changed() => {
                        if changed.is_err() { break 'registration; }
                        break;
                    }
                }
            }
        }
        self.scoped.send_replace(None);
        self.supervisor.route_host().update_lease(None);
        self.supervisor.shutdown().await;
    }
}
