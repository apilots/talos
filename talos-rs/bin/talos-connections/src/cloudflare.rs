//! Cloudflare deployment settings for the standalone Connections service.
use std::{env, sync::Arc};
use talos_config::connections_service::CloudflareTunnelQuota;
use talos_connections::{
    provisioning::{
        CloudflareConfig, CloudflareProvider, ConnectorManager, SystemLifecycleClock,
        TunnelLifecycleConfig,
    },
    ConnectionsStore, PublicForwarderKind,
};
use talos_error::{ErrorCode, TalosError, TalosResult};

const PREFIX: &str = "TALOS_CONNECTIONS_CLOUDFLARE_";

pub(super) struct Pilot {
    config: CloudflareConfig,
    token: String,
    online_idle_secs: Option<i64>,
    retain_stopped: bool,
}

impl Pilot {
    /// The caller has already required route pilot opt-in for explicit forwarders.
    pub(super) fn load(forwarder: Option<PublicForwarderKind>) -> TalosResult<Option<Self>> {
        if forwarder != Some(PublicForwarderKind::Cloudflare) {
            return Ok(None);
        }
        match env::var(format!("{PREFIX}ENABLED")).as_deref() {
            // An explicit Cloudflare deployment must never advertise an
            // endpoint with neither a real provider nor Native forwarding.
            Err(env::VarError::NotPresent) | Ok("0") => return Err(invalid("ENABLED")),
            Ok("1") => {}
            _ => return Err(invalid("ENABLED")),
        }
        let online_idle_secs = match env::var(format!("{PREFIX}ONLINE_IDLE_SECS")).as_deref() {
            Err(env::VarError::NotPresent) => None,
            Ok("60") => Some(60),
            Ok("600") => Some(600),
            Ok("1800") => Some(1800),
            _ => return Err(invalid("ONLINE_IDLE_SECS")),
        };
        let retain_stopped = match env::var(format!("{PREFIX}RETAIN_STOPPED")).as_deref() {
            Err(env::VarError::NotPresent) | Ok("0") => false,
            Ok("1") if online_idle_secs.is_some() => true,
            Ok("1") => return Err(invalid("ONLINE_IDLE_SECS")),
            _ => return Err(invalid("RETAIN_STOPPED")),
        };
        let config = CloudflareConfig {
            account_id: required("ACCOUNT_ID")?,
            zone_id: required("ZONE_ID")?,
            zone_name: required("ZONE_NAME")?,
            origin_port: required("ORIGIN_PORT")?
                .parse()
                .map_err(|_| invalid("ORIGIN_PORT"))?,
            origin_server_name: required("ORIGIN_SERVER_NAME")?,
            ca_pool: required("CA_POOL")?,
        };
        Ok(Some(Self {
            config,
            token: read_token()?,
            online_idle_secs,
            retain_stopped,
        }))
    }

    pub(super) fn into_manager(
        self,
        store: ConnectionsStore,
        quota: CloudflareTunnelQuota,
    ) -> TalosResult<Arc<ConnectorManager>> {
        let provider =
            CloudflareProvider::new(store.clone(), self.config, self.token).map_err(|_| {
                TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Invalid Cloudflare pilot configuration or credential.",
                )
            })?;
        // Retaining a stopped Tunnel keeps its slot occupied.
        let provider = provider.with_retained_stop(self.retain_stopped);
        let limits = TunnelLifecycleConfig {
            deployment_max_slots: quota.deployment_max_slots,
            deployment_headroom_slots: quota.deployment_headroom_slots,
            per_owner_max_slots: quota.per_owner_max_slots,
            cleanup_enabled: true,
            cleanup_dry_run: false,
            online_idle_retirement_secs: self.online_idle_secs,
            ..Default::default()
        };
        Ok(Arc::new(ConnectorManager::new(
            store,
            Arc::new(provider),
            Arc::new(SystemLifecycleClock),
            limits,
        )))
    }
}

fn invalid(name: &str) -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        format!("Missing or invalid {PREFIX}{name}."),
    )
}

fn required(name: &str) -> TalosResult<String> {
    env::var(format!("{PREFIX}{name}"))
        .ok()
        .filter(|v| !v.is_empty() && v.trim() == v)
        .ok_or_else(|| invalid(name))
}

#[cfg(unix)]
fn read_token() -> TalosResult<String> {
    const KEY: &str = "API_TOKEN_FILE";
    let path = std::path::PathBuf::from(required(KEY)?);
    let mut token = super::private_file::read(&path, 4096 + 2).map_err(|_| invalid(KEY))?;
    if token.ends_with('\n') {
        token.pop();
        if token.ends_with('\r') {
            token.pop();
        }
    }
    if token.is_empty() || token.len() > 4096 || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(invalid(KEY));
    }
    Ok(token)
}

#[cfg(not(unix))]
fn read_token() -> TalosResult<String> {
    Err(TalosError::new(
        ErrorCode::InvalidRequest,
        "Cloudflare pilot requires Unix credential file permissions.",
    ))
}
