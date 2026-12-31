//! Unix process owner for an explicitly provisioned, remotely managed Tunnel.
//! Local readiness never substitutes for Control's ingress and Host proof checks.

use std::fs::{self, File};
use std::io::{self, Read, Seek, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use sha2::{Digest, Sha256};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_tools_sandbox::ToolProcessTerminationTarget;
use talos_types::computer_routes::{validate_https_origin, RouteKind};
use tempfile::TempDir;
use tokio::process::{Child, Command};
use tokio::sync::{oneshot, watch, Mutex, Notify};
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;

use crate::connector_supervisor::{
    ConnectorHealth, ManagedConnectorController, ManagedConnectorStatus, ManagedConnectorTarget,
};

use super::cloudflared_lease::ConnectorLease;
use super::edge_probe::{EdgeIdentity, EdgeProbe};
use super::sha256_bytes;

/// Local operator settings. The digest pins one approved executable, including
/// its version and support for reading a token file from an inherited fd.
#[derive(Clone)]
pub struct CloudflaredConfig {
    pub binary_path: PathBuf,
    pub binary_sha256: [u8; 32],
    pub local_target: String,
    pub startup_timeout: Duration,
    pub stop_timeout: Duration,
}

/// Use RouteHostHandle::start_cloudflared_supervisor for lease-bound operation.
/// Standalone callers own authorization, lease invalidation and shutdown.
pub struct CloudflaredController {
    config: CloudflaredConfig,
    client: reqwest::Client,
    running: Mutex<Option<Instance>>,
    stop: watch::Sender<()>,
    pub(super) lease: Option<ConnectorLease>,
    pub(super) identity: Option<Arc<EdgeIdentity>>,
    trigger: Arc<Notify>,
}

struct Instance {
    status: ManagedConnectorStatus,
    incarnation: String,
    origin: String,
    token_hash: [u8; 32],
    endpoint: Option<String>,
    probe: Option<Arc<EdgeProbe>>,
    stop: CancellationToken,
    task: JoinHandle<io::Result<()>>,
}

impl Instance {
    async fn observed(&self, client: &reqwest::Client) -> ManagedConnectorStatus {
        let mut status = self.status.clone();
        if let Some(endpoint) = &self.endpoint {
            if !self.task.is_finished() && !is_ready(client, endpoint).await {
                // Leave reconnection to cloudflared. The next Control exchange
                // must not report the stale Ready state while it reconnects.
                if let Some(probe) = &self.probe {
                    probe.disconnected();
                }
                status.health = ConnectorHealth::Starting;
            }
        }
        if self.probe.as_ref().is_some_and(|probe| !probe.ready()) {
            status.health = ConnectorHealth::Starting;
        }
        if self.stop.is_cancelled() || self.task.is_finished() {
            status.health = ConnectorHealth::Failed("Cloudflared unavailable.".into());
        }
        status
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

fn unavailable() -> TalosError {
    TalosError::new(
        ErrorCode::ServiceUnavailable,
        "Cloudflared process or readiness check failed.",
    )
}

impl CloudflaredController {
    pub fn new(config: CloudflaredConfig) -> TalosResult<Self> {
        let valid_target = config
            .local_target
            .strip_prefix("https://127.0.0.1:")
            .is_some_and(|port| {
                port.parse::<u16>()
                    .is_ok_and(|p| p != 0 && p.to_string() == port)
            });
        if !valid_target
            || !config.binary_path.is_absolute()
            || config.binary_sha256 == [0; 32]
            || config.startup_timeout.is_zero()
            || config.stop_timeout.is_zero()
        {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Invalid cloudflared path, checksum, restricted HTTPS target or timeout.",
            ));
        }
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_millis(300))
            .build()
            .map_err(|_| unavailable())?;
        Ok(Self {
            config,
            client,
            running: Mutex::new(None),
            stop: watch::channel(()).0,
            lease: None,
            identity: None,
            trigger: Arc::new(Notify::new()),
        })
    }

    async fn retire(&self, slot: &mut Option<Instance>) -> TalosResult<()> {
        let Some(instance) = slot.as_mut() else {
            return Ok(());
        };
        instance.stop.cancel();
        // Retain ownership across timeout or caller cancellation. Never start
        // another replica until this worker has reaped the previous child.
        let result = timeout(self.config.stop_timeout, &mut instance.task)
            .await
            .map_err(|_| unavailable())?;
        *slot = None;
        result
            .map_err(|_| unavailable())?
            .map_err(|_| unavailable())
    }
}

#[async_trait]
impl ManagedConnectorController for CloudflaredController {
    fn health_trigger(&self) -> Option<Arc<Notify>> {
        Some(self.trigger.clone())
    }

    async fn start(&self, target: ManagedConnectorTarget) -> TalosResult<ManagedConnectorStatus> {
        if target.local_target != self.config.local_target
            || validate_https_origin(&target.origin, RouteKind::Tunnel).is_err()
            || target.connector_token.is_empty()
            || !target.connector_token.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Invalid cloudflared target.",
            ));
        }
        let probe = self
            .identity
            .as_ref()
            .map(|identity| {
                EdgeProbe::new(identity.clone(), &target, self.trigger.clone()).map(Arc::new)
            })
            .transpose()?;
        let worker_probe = probe.clone();
        let mut stopped = self.stop.subscribe();
        let mut slot = self.running.lock().await;
        let token_hash = sha256_bytes(target.connector_token.as_bytes());
        if let Some(instance) = slot.as_ref() {
            let status = &instance.status;
            if status.allocation_id == target.allocation_id
                && status.allocation_generation == target.allocation_generation
                && status.binding_revision == target.binding_revision
                && instance.incarnation == target.host_incarnation
                && instance.origin == target.origin
                && instance.token_hash == token_hash
                && !instance.stop.is_cancelled()
                && !instance.task.is_finished()
            {
                return Ok(instance.observed(&self.client).await);
            }
        }
        self.retire(&mut slot).await?;
        if stopped.has_changed().unwrap_or(true) {
            return Err(unavailable());
        }
        let stop = CancellationToken::new();
        let cancellation = stop.clone().drop_guard();
        let (ready, started) = oneshot::channel();
        let config = self.config.clone();
        let client = self.client.clone();
        let lease = self.lease.clone();
        let incarnation = target.host_incarnation.clone();
        let token = target.connector_token;
        let worker_stop = stop.clone();
        let task = tokio::spawn(async move {
            let revoked = async {
                match lease {
                    Some(lease) => lease.revoked(&incarnation).await,
                    None => std::future::pending().await,
                }
            };
            tokio::pin!(revoked);
            let mut process = tokio::select! {
                biased;
                _ = &mut revoked => return Ok(()),
                _ = worker_stop.cancelled() => return Ok(()),
                launched = launch(config.clone(), token) => launched?,
            };
            tokio::select! {
                biased;
                _ = &mut revoked => worker_stop.cancel(),
                _ = worker_stop.cancelled() => {
                    if let Some(pid) = process.child.id() {
                        let _ = ToolProcessTerminationTarget::Process(pid).terminate();
                        if let Ok(result) = timeout(config.stop_timeout / 2, process.child.wait()).await {
                            return result.map(|_| ());
                        }
                    }
                }
                result = process.child.wait() => return result.map(|_| ()),
                _ = publish_readiness(&client, &process.endpoint, &process.token, ready, worker_probe) => (),
            }
            process.child.kill().await
        });
        let status = ManagedConnectorStatus {
            allocation_id: target.allocation_id,
            allocation_generation: target.allocation_generation,
            binding_revision: target.binding_revision,
            health: ConnectorHealth::Ready,
        };
        *slot = Some(Instance {
            status: status.clone(),
            incarnation: target.host_incarnation,
            origin: target.origin,
            token_hash,
            endpoint: None,
            probe,
            stop,
            task,
        });
        let ready = tokio::select! {
            biased;
            _ = stopped.changed() => None,
            result = timeout(self.config.startup_timeout, started) => result.ok().and_then(Result::ok),
        };
        if let (Some(endpoint), Some(instance)) = (ready, slot.as_mut()) {
            if !instance.task.is_finished() && !instance.stop.is_cancelled() {
                instance.endpoint = Some(endpoint);
                cancellation.disarm();
                return Ok(instance.observed(&self.client).await);
            }
        }
        self.retire(&mut slot).await?;
        Err(unavailable())
    }

    async fn stop(&self) -> TalosResult<()> {
        self.stop.send_replace(());
        let mut slot = self.running.lock().await;
        self.retire(&mut slot).await
    }

    async fn status(&self) -> Option<ManagedConnectorStatus> {
        let slot = self.running.lock().await;
        let instance = slot.as_ref()?;
        Some(instance.observed(&self.client).await)
    }
}

struct Process {
    child: Child,
    endpoint: String,
    token: File,
    _private: TempDir,
}

async fn launch(config: CloudflaredConfig, token: String) -> io::Result<Process> {
    let private = tokio::task::spawn_blocking(move || verified_copy(&config)).await??;
    // No recoverable pathname, including on Host crash. The child opens its
    // own inherited stdin via --token-file. Truncate after the first /ready.
    let mut secret = tempfile::tempfile_in(private.path())?;
    secret.set_permissions(fs::Permissions::from_mode(0o600))?;
    if secret.metadata()?.nlink() != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    secret.write_all(token.as_bytes())?;
    secret.rewind()?;
    drop(token);
    let metrics = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?.local_addr()?;
    let child = Command::new(private.path().join("cloudflared"))
        .env_clear()
        .current_dir(private.path())
        .args([
            "tunnel",
            "--no-autoupdate",
            "--config",
            "config.yml",
            "--metrics",
        ])
        .arg(metrics.to_string())
        .args(["run", "--token-file", "/dev/fd/0"])
        .stdin(Stdio::from(secret.try_clone()?))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    Ok(Process {
        child,
        endpoint: format!("http://{metrics}/ready"),
        token: secret,
        _private: private,
    })
}

// Execute exactly the bytes checked here, even if the configured file changes
// between verification and spawn. Ignore ambient cloudflared configuration.
fn verified_copy(config: &CloudflaredConfig) -> io::Result<TempDir> {
    let metadata = config.binary_path.symlink_metadata()?;
    if !metadata.is_file() || metadata.permissions().mode() & 0o111 == 0 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let private = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()?;
    let mut source = File::open(&config.binary_path)?;
    let copy = private.path().join("cloudflared");
    let mut output = File::create_new(&copy)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let n = source.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
        output.write_all(&buffer[..n])?;
    }
    if <[u8; 32]>::from(hash.finalize()) != config.binary_sha256 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    fs::set_permissions(copy, fs::Permissions::from_mode(0o500))?;
    fs::write(private.path().join("config.yml"), b"{}\n")?;
    Ok(private)
}

pub(super) async fn is_ready(client: &reqwest::Client, endpoint: &str) -> bool {
    client
        .get(endpoint)
        .send()
        .await
        .is_ok_and(|response| response.status() == reqwest::StatusCode::OK)
}

async fn publish_readiness(
    client: &reqwest::Client,
    endpoint: &str,
    token: &File,
    ready: oneshot::Sender<String>,
    probe: Option<Arc<EdgeProbe>>,
) {
    while !is_ready(client, endpoint).await {
        sleep(Duration::from_millis(50)).await;
    }
    if token.set_len(0).is_ok() && ready.send(endpoint.to_owned()).is_ok() {
        if let Some(probe) = probe {
            probe.monitor(client, endpoint).await;
        }
        std::future::pending().await
    }
}
