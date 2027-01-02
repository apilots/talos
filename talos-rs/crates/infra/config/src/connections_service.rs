//! Standalone Connections configuration. No product environment or upgrade state.
use std::path::{Path, PathBuf};

use crate::domains::connections::origin;
use serde::Deserialize;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_fs::FileSystem;
use talos_logging::LoggingConfig;
use url::Url;

use crate::{loader, validate::invalid, CloudAuthConfig, TalosPaths};

const FILE: &str = "talos-connections.yaml";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceConfig {
    pub gateway: Gateway,
    #[serde(default = "crate::default_timezone")]
    pub timezone: String,
    #[serde(default)]
    pub logging: LoggingConfig,
    pub cloud: Cloud,
    pub connections: Connections,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Gateway {
    pub host: String,
    pub port: u16,
    pub auth: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cloud {
    pub api_base_url: String,
    pub web_base_url: String,
    #[serde(default)]
    pub auth: CloudAuthConfig,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PublicForwarder {
    #[default]
    Native,
    Cloudflare,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Connections {
    pub base_url: String,
    pub preview_base_url: Option<String>,
    #[serde(default)]
    pub allowed_origins: Vec<String>,
    #[serde(default)]
    pub trust_forwarded_proto: bool,
    #[serde(default)]
    pub public_forwarder: PublicForwarder,
    #[serde(default)]
    pub cloudflare_tunnel_quota: CloudflareTunnelQuota,
}

/// Slots count allocated Tunnels, including retained idle resources, not users or streams.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CloudflareTunnelQuota {
    pub deployment_max_slots: usize,
    pub deployment_headroom_slots: usize,
    pub per_owner_max_slots: usize,
}

impl Default for CloudflareTunnelQuota {
    fn default() -> Self {
        // An upgrade must not silently increase the previous single-slot allowance.
        Self {
            deployment_max_slots: 1,
            deployment_headroom_slots: 0,
            per_owner_max_slots: 1,
        }
    }
}

impl ServiceConfig {
    pub fn load(paths: &TalosPaths) -> TalosResult<Self> {
        let explicit = std::env::var_os("TALOS_CONNECTIONS_CONFIG").map(PathBuf::from);
        Self::load_at(paths, explicit.as_deref(), loader::required_resource_dir)
    }

    fn load_at(
        paths: &TalosPaths,
        explicit: Option<&Path>,
        resources: impl FnOnce() -> TalosResult<PathBuf>,
    ) -> TalosResult<Self> {
        let default = paths.conf_dir.join(FILE);
        let path = explicit.unwrap_or(&default);
        let fs = talos_fs::std_fs();
        let config = if let Some(raw) = fs.read_file(path)? {
            Self::parse(&raw, paths)?
        } else if explicit.is_some() {
            return Err(invalid(format!(
                "Missing Connections config at {}",
                path.display()
            )));
        } else {
            talos_fs::create_directory(&paths.conf_dir, true)?;
            let _lock = fs.with_file_lock(&path.with_extension("yaml.lock"))?;
            if let Some(raw) = fs.read_file(path)? {
                Self::parse(&raw, paths)?
            } else {
                let source = resources()?.join("conf").join(FILE);
                let raw = fs.read_file(&source)?.ok_or_else(|| {
                    invalid(format!(
                        "Missing Connections template at {}",
                        source.display()
                    ))
                })?;
                let config = Self::parse(&raw, paths)?;
                fs.write_file(path, &raw)?;
                config
            }
        };
        talos_fs::create_directory(&paths.data_dir, true)?;
        Ok(config)
    }

    fn parse(raw: &str, paths: &TalosPaths) -> TalosResult<Self> {
        let mut config: Self = serde_yaml::from_str(raw).map_err(|error| {
            TalosError::from_source(ErrorCode::InvalidRequest, "Invalid Connections YAML", error)
        })?;
        if !config.gateway.auth || config.gateway.host.trim().is_empty() || config.gateway.port == 0
        {
            return Err(invalid(
                "Connections requires gateway.host, a positive port and gateway.auth=true",
            ));
        }
        crate::parse_timezone(&config.timezone)?;
        config.logging.file.get_or_insert_with(|| {
            paths
                .logs_dir
                .join("talos-connections.log")
                .to_string_lossy()
                .into_owned()
        });
        if config.cloud.auth.introspection_cache_ttl_seconds == 0 {
            return Err(invalid(
                "cloud.auth.introspection_cache_ttl_seconds must be positive",
            ));
        }
        origin(&config.cloud.api_base_url)?;
        origin(&config.cloud.web_base_url)?;
        let connections = &mut config.connections;
        let quota = connections.cloudflare_tunnel_quota;
        if quota.deployment_headroom_slots >= quota.deployment_max_slots {
            return Err(invalid(
                "connections.cloudflare_tunnel_quota.deployment_max_slots must exceed deployment_headroom_slots",
            ));
        }
        if quota.per_owner_max_slots == 0
            || quota.per_owner_max_slots
                > quota.deployment_max_slots - quota.deployment_headroom_slots
        {
            return Err(invalid(
                "connections.cloudflare_tunnel_quota.per_owner_max_slots must be positive and fit within the unreserved slots",
            ));
        }
        let preview = connections
            .preview_base_url
            .as_deref()
            .map(origin)
            .transpose()?;
        if preview.as_ref().is_some_and(|url| url.domain().is_none()) {
            return Err(invalid("Connections preview requires a dedicated domain"));
        }
        if connections.public_forwarder == PublicForwarder::Cloudflare && preview.is_some() {
            return Err(invalid(
                "Cloudflare public forwarder cannot be combined with Native preview_base_url",
            ));
        }
        for raw in
            std::iter::once(&mut connections.base_url).chain(&mut connections.allowed_origins)
        {
            let url = origin(raw)?;
            if let Some(domain) = preview.as_ref().and_then(Url::domain) {
                let host = url.host_str().unwrap_or_default().trim_end_matches('.');
                let domain = domain.trim_end_matches('.');
                if host == domain || host.ends_with(&format!(".{domain}")) {
                    return Err(invalid(
                        "Preview hosts must be isolated from Connections browser origins",
                    ));
                }
            }
            *raw = url.origin().ascii_serialization();
        }
        Ok(config)
    }
}

#[cfg(test)]
#[path = "connections_service_tests.rs"]
mod tests;
