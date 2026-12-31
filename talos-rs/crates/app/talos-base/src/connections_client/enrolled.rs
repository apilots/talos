//! Platform enrollment for the CLI, embedded runtime and native Desktop.
//! A configured profile is mandatory for that process. It is never inferred
//! from the selected Computer or downloaded during route discovery.

use talos_config::ConnectionsConfig;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_sdk::AppServerClient;
use talos_service::Actor;

pub(crate) const PROFILE_ENV: &str = "TALOS_CONNECTIONS_ROUTE_CLIENT_FILE";

fn invalid() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "Invalid Computer client enrollment, target or private key.",
    )
}

pub fn computer_client(
    config: &ConnectionsConfig,
    actor: &Actor,
    computer: &str,
) -> TalosResult<AppServerClient> {
    let token = actor
        .access_token
        .as_deref()
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(TalosError::authorization_denied)?;
    let ca = talos_service::read_trusted_ca(config.trusted_ca_file.as_deref())?;
    let Some(path) = std::env::var_os(PROFILE_ENV) else {
        return AppServerClient::connect_computer_http(
            &config.base_url,
            token.to_owned(),
            computer.to_owned(),
            ca.as_deref(),
        );
    };
    #[cfg(unix)]
    {
        enrolled(
            config,
            actor,
            computer,
            token,
            ca.as_deref(),
            std::path::Path::new(&path),
        )
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Err(invalid())
    }
}

#[cfg(unix)]
fn enrolled(
    config: &ConnectionsConfig,
    actor: &Actor,
    computer: &str,
    token: &str,
    ca: Option<&[u8]>,
    path: &std::path::Path,
) -> TalosResult<AppServerClient> {
    use crate::owned_file::read_owned;
    use serde::Deserialize;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;
    use talos_sdk::computer_routes::{ComputerRouteConfig, EnrolledDevice, ReqwestRouteTransport};

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Profile {
        control_origin: String,
        account_id: String,
        device_key_id: String,
        signing_key_file: PathBuf,
        hosts: Vec<Host>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Host {
        computer_id: String,
        verification_key: String,
        direct_origin: Option<String>,
        direct_ca_file: Option<PathBuf>,
        tunnel_zone: Option<String>,
    }

    let profile: Profile =
        serde_json::from_slice(&read_owned(path, true)?).map_err(|_| invalid())?;
    let origin = reqwest::Url::parse(&config.base_url).map_err(|_| invalid())?;
    if origin.origin().ascii_serialization() != profile.control_origin
        || profile.account_id != actor.user_id
        || actor.auth_disabled
        || origin.path() != "/"
        || origin.query().is_some()
        || origin.fragment().is_some()
        || !origin.username().is_empty()
        || origin.password().is_some()
    {
        return Err(TalosError::authorization_denied());
    }
    let mut hosts = profile
        .hosts
        .into_iter()
        .filter(|h| h.computer_id == computer);
    let host = hosts.next().ok_or_else(TalosError::authorization_denied)?;
    if hosts.next().is_some() || (host.direct_origin.is_none() && host.direct_ca_file.is_some()) {
        return Err(invalid());
    }
    let device = EnrolledDevice::new(
        &read_owned(&profile.signing_key_file, true)?,
        &profile.device_key_id,
        host.computer_id,
        host.verification_key,
        host.direct_origin,
        host.tunnel_zone,
    )
    .map_err(|_| invalid())?;
    let direct_ca = host
        .direct_ca_file
        .map(|p| read_owned(&p, false))
        .transpose()?;
    let transport =
        ReqwestRouteTransport::new(ca, direct_ca.as_deref(), None, Duration::from_secs(10))?;
    let config = ComputerRouteConfig::new(
        &profile.control_origin,
        &profile.control_origin,
        profile.account_id,
        computer,
        profile.device_key_id,
        token,
    );
    AppServerClient::connect_computer_routes(config, Arc::new(device), Arc::new(transport))
}
