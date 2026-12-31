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

const SYSTEM_TOKEN_PREFIX: &str = "talos_sys_";

fn validate_system_token(raw: std::ffi::OsString) -> TalosResult<String> {
    let token = raw.into_string().map_err(|_| {
        TalosError::new(ErrorCode::Unauthenticated, "Invalid system Gateway token.")
    })?;
    let valid_secret = token
        .strip_prefix(SYSTEM_TOKEN_PREFIX)
        .is_some_and(|secret| !secret.is_empty() && !secret.chars().any(char::is_whitespace));
    if !valid_secret || reqwest::header::HeaderValue::from_str(&token).is_err() {
        return Err(TalosError::new(
            ErrorCode::Unauthenticated,
            "Invalid system Gateway token.",
        ));
    }
    Ok(token)
}

pub async fn connect_gateway(config: GatewayClientConfig) -> TalosResult<AppServerClient> {
    match (config.gateway, config.token) {
        (Some(url), Some(token)) => {
            if token.0.starts_with(SYSTEM_TOKEN_PREFIX) {
                return Err(TalosError::new(
                    ErrorCode::PermissionDenied,
                    "System credentials cannot be used with an explicit Gateway URL.",
                ));
            }
            AppServerClient::connect_http(
                url.as_str(),
                token.0,
                None,
                None,
                crate::app_server::HttpAuthMode::ExplicitUser,
            )
        }
        (None, None) => {
            let origin = std::env::var_os("TALOS_GATEWAY_URL")
                .map(|s| s.into_string().map_err(|_| invalid_address()))
                .transpose()?;
            // ACP can mask an inherited secret only with an empty value.
            // A pinned Server origin still rejects user login in connect_local.
            let system_token = std::env::var_os("TALOS_SYSTEM_TOKEN")
                .filter(|value| !value.is_empty() || origin.is_none())
                .map(validate_system_token)
                .transpose()?;
            if system_token.is_some() && origin.is_none() {
                return Err(TalosError::new(
                    ErrorCode::Unauthenticated,
                    "TALOS_SYSTEM_TOKEN requires TALOS_GATEWAY_URL.",
                ));
            }
            let home = talos_config::resolve_talos_home();
            connect_attached(home, origin, system_token).await
        }
        _ => Err(invalid_address()),
    }
}

/// Use the host's pinned attachment without consulting shell or process overrides.
pub async fn connect_harness(
    gateway: &talos_types::harness_gateway::HarnessGateway,
) -> TalosResult<AppServerClient> {
    let mut env = std::collections::BTreeMap::new();
    gateway.apply(&mut env);
    let home = env.remove("TALOS_HOME").ok_or_else(unavailable)?;
    let origin = env.remove("TALOS_GATEWAY_URL").ok_or_else(unavailable)?;
    let token = env
        .remove("TALOS_SYSTEM_TOKEN")
        .map(|value| validate_system_token(value.into()))
        .transpose()?;
    connect_attached(home.into(), Some(origin), token).await
}

async fn connect_attached(
    home: PathBuf,
    origin: Option<String>,
    system_token: Option<String>,
) -> TalosResult<AppServerClient> {
    // An empty profile would resolve registration and credentials against the project.
    if home.as_os_str().is_empty() {
        return Err(unavailable());
    }
    tokio::task::spawn_blocking(move || match (system_token, origin) {
        (Some(token), Some(origin)) => connect_local_system(&home, &origin, token),
        (None, origin) => connect_local(&home, origin.as_deref()),
        (Some(_), None) => unreachable!("checked above"),
    })
    .await
    .map_err(|e| TalosError::internal_with_source("Local Gateway discovery failed.", e))?
}

fn connect_local_system(
    home: &Path,
    origin: &str,
    system_token: String,
) -> TalosResult<AppServerClient> {
    let host = discover(home, Some(origin))?;
    if !host.server {
        return Err(TalosError::new(
            ErrorCode::PermissionDenied,
            "System credentials require a verified local Talos Server.",
        ));
    }
    AppServerClient::connect_http(
        &host.origin(),
        system_token,
        None,
        Some(host.certificate.as_bytes()),
        crate::app_server::HttpAuthMode::LocalSystem,
    )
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
        crate::app_server::HttpAuthMode::LocalUser,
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
