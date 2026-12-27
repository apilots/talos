//! Direct Gateway access. Only an explicitly paired origin and token may leave the local profile.
use crate::AppServerClient;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use talos_auth::CloudSessionCache;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_fs::FileSystem;

pub struct GatewayToken(String);

impl From<String> for GatewayToken {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl std::fmt::Debug for GatewayToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[REDACTED]")
    }
}

#[derive(Default)]
pub struct GatewayClientConfig {
    pub gateway: Option<reqwest::Url>,
    pub token: Option<GatewayToken>,
}

pub(crate) fn validate_origin(origin: &reqwest::Url) -> TalosResult<bool> {
    let loopback = origin.host_str().is_some_and(|host| {
        host == "localhost"
            || host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    });
    if origin.port() == Some(0)
        || (origin.scheme() != "https" && !(origin.scheme() == "http" && loopback))
        || origin.path() != "/"
        || origin.query().is_some()
        || origin.fragment().is_some()
        || !origin.username().is_empty()
        || origin.password().is_some()
    {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Talos Server requires a secure origin.",
        ));
    }
    Ok(loopback)
}

impl GatewayClientConfig {
    pub fn parse_origin(endpoint: &str) -> TalosResult<reqwest::Url> {
        // URL parsing normalizes dot segments and backslashes. Validate the
        // supplied origin before normalization can turn a path into "/".
        let (_, authority) = endpoint.split_once("://").ok_or_else(invalid_address)?;
        if authority
            .strip_suffix('/')
            .unwrap_or(authority)
            .contains(['/', '\\', '@'])
            || endpoint.chars().any(char::is_whitespace)
        {
            return Err(invalid_address());
        }
        let url = reqwest::Url::parse(endpoint).map_err(|_| invalid_address())?;
        validate_origin(&url)?;
        Ok(url)
    }

    pub fn explicit(endpoint: &str, token: GatewayToken) -> TalosResult<Self> {
        let url = Self::parse_origin(endpoint)?;
        Ok(Self {
            gateway: Some(url),
            token: Some(token),
        })
    }
}

fn invalid_address() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "Provide a Gateway origin and a matching access token.",
    )
}

pub async fn connect_gateway(config: GatewayClientConfig) -> TalosResult<AppServerClient> {
    if crate::in_swarm_role() {
        return Err(TalosError::new(
            ErrorCode::PermissionDenied,
            "A Swarm role cannot connect to a user Gateway.",
        ));
    }
    match (config.gateway, config.token) {
        (Some(url), Some(token)) => {
            AppServerClient::connect_http(url.as_str(), token.0, None, None)
        }
        (None, None) => {
            if std::env::var_os("TALOS_SYSTEM_TOKEN").is_some() {
                // Management commands have no system permission. Never fall back to the operator.
                return Err(TalosError::new(
                    ErrorCode::PermissionDenied,
                    "This operation requires a user access token.",
                ));
            }
            let origin = std::env::var_os("TALOS_GATEWAY_URL")
                .map(|s| s.into_string().map_err(|_| invalid_address()))
                .transpose()?;
            let home = talos_config::resolve_talos_home();
            tokio::task::spawn_blocking(move || connect_local(&home, origin.as_deref()))
                .await
                .map_err(|e| {
                    TalosError::internal_with_source("Local Gateway discovery failed.", e)
                })?
        }
        _ => Err(invalid_address()),
    }
}

fn connect_local(home: &Path, origin: Option<&str>) -> TalosResult<AppServerClient> {
    let host = discover(home, origin)?;
    if host.server && origin.is_some() {
        return Err(TalosError::new(
            ErrorCode::PermissionDenied,
            "A Server harness cannot use the operator's login.",
        ));
    }
    let login = CloudSessionCache::for_talos_home(home)
        .load_candidate(CloudSessionCache::now_ms())?
        .ok_or_else(|| {
            TalosError::new(
                ErrorCode::Unauthenticated,
                "Sign in to Talos or supply --gateway and --token-stdin.",
            )
        })?;
    AppServerClient::connect_http(
        &host.origin(),
        login.access_token,
        None,
        Some(host.certificate.as_bytes()),
    )
}

/// The certificate is public. Its private key only exists in the issuing runtime.
/// A pinned TLS connection also protects retries if a port is later reused.
#[derive(Serialize, Deserialize)]
struct Endpoint {
    port: u16,
    certificate: String,
    server: bool,
}

impl Endpoint {
    fn origin(&self) -> String {
        format!("https://127.0.0.1:{}", self.port)
    }
}

fn directory(home: &Path) -> PathBuf {
    home.join("run").join("gateways")
}

/// A registration lives exactly as long as its listener. Crashed hosts leave
/// unlocked records, which cannot be selected by a subsequent SDK client.
pub struct LocalGatewayRegistration {
    path: PathBuf,
    _lease: talos_fs::FileLock,
}

impl LocalGatewayRegistration {
    pub fn publish(home: &Path, port: u16, certificate: String, server: bool) -> TalosResult<Self> {
        let path = directory(home).join(format!("{}.json", uuid::Uuid::new_v4()));
        let lease = talos_fs::std_fs().with_file_lock(&path.with_extension("lock"))?;
        let registration = Self {
            path,
            _lease: lease,
        };
        talos_fs::write_json_pretty(
            &registration.path,
            &Endpoint {
                port,
                certificate,
                server,
            },
        )?;
        Ok(registration)
    }
}

impl Drop for LocalGatewayRegistration {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        let _ = std::fs::remove_file(self.path.with_extension("lock"));
    }
}

fn unavailable() -> TalosError {
    TalosError::new(
        ErrorCode::ServiceUnavailable,
        "No matching local Talos Gateway. Start a host or use --gateway and --token-stdin.",
    )
}

fn discover(home: &Path, origin: Option<&str>) -> TalosResult<Endpoint> {
    let selected = origin
        .map(|s| {
            let url = GatewayClientConfig::parse_origin(s)?;
            if url.scheme() != "https" || url.host_str() != Some("127.0.0.1") {
                return Err(invalid_address());
            }
            url.port()
                .filter(|port| *port != 0)
                .ok_or_else(invalid_address)
        })
        .transpose()?;
    let mut found = None;
    let entries = std::fs::read_dir(directory(home)).map_err(|_| unavailable())?;
    for entry in entries {
        let entry = entry.map_err(|_| unavailable())?;
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "json")
            || !entry.file_type().is_ok_and(|t| t.is_file())
        {
            continue;
        }
        let lock = path.with_extension("lock");
        // Discovery must work with read-only profile access. Never create a
        // lock file if the host exits while we enumerate its registration.
        if !lock.symlink_metadata().is_ok_and(|meta| meta.is_file()) {
            continue;
        }
        let lease = match std::fs::File::open(&lock) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return Err(unavailable()),
        };
        match lease.try_lock_shared() {
            Ok(()) => continue,
            Err(std::fs::TryLockError::WouldBlock) => {}
            Err(std::fs::TryLockError::Error(_)) => return Err(unavailable()),
        }
        let host: Endpoint = match talos_fs::read_json(&path) {
            Err(error) if error.is_code(ErrorCode::PathNotFound) => continue,
            result => result?,
        };
        if selected.is_some_and(|port| port != host.port) {
            continue;
        }
        if found.replace(host).is_some() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Multiple local Talos Gateways. Select one using --gateway and --token-stdin.",
            ));
        }
    }
    found.ok_or_else(unavailable)
}

#[cfg(test)]
#[path = "connection_tests.rs"]
mod tests;
