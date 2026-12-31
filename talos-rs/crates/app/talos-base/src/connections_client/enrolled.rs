//! Platform enrollment for the CLI, embedded runtime and native Desktop.
//! A configured profile is mandatory for that process. It is never inferred
//! from the selected Computer or downloaded during route discovery.

use std::{sync::Arc, time::Duration};
use talos_config::ConnectionsConfig;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_sdk::computer_routes::{
    proof::sha256_bytes, ComputerRouteConfig, EnrolledDevice, ReqwestRouteTransport,
};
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
    if let Some(path) = std::env::var_os(PROFILE_ENV) {
        return Enrollment::read(config, actor, computer, &path)?
            .ok_or_else(TalosError::authorization_denied)?
            .connect();
    }
    let token = access_token(actor)?;
    let ca = talos_service::read_trusted_ca(config.trusted_ca_file.as_deref())?;
    AppServerClient::connect_computer_http(
        &config.base_url,
        token.to_owned(),
        computer.to_owned(),
        ca.as_deref(),
    )
}

fn access_token(actor: &Actor) -> TalosResult<&str> {
    actor
        .access_token
        .as_deref()
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(TalosError::authorization_denied)
}

/// The account and token are fenced separately by the personal client owner.
/// Fingerprint the actual validated inputs. A path or key ID alone does not
/// identify the trust material and may survive an in-place replacement.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct EnrollmentScope {
    profile: [u8; 32],
    signing_key: [u8; 32],
    ca: Option<[u8; 32]>,
}

pub(crate) struct Enrollment {
    pub scope: EnrollmentScope,
    pub direct_trust: Option<[u8; 32]>,
    config: ComputerRouteConfig,
    device: EnrolledDevice,
    ca: Option<Vec<u8>>,
    direct_ca: Option<Vec<u8>>,
}

impl Enrollment {
    pub(crate) fn connect(self) -> TalosResult<AppServerClient> {
        let transport = ReqwestRouteTransport::new(
            self.ca.as_deref(),
            self.direct_ca.as_deref(),
            None,
            Duration::from_secs(10),
        )?;
        AppServerClient::connect_computer_routes(
            self.config,
            Arc::new(self.device),
            Arc::new(transport),
        )
    }

    #[cfg(not(unix))]
    pub(crate) fn read(
        _: &ConnectionsConfig,
        _: &Actor,
        _: &str,
        _: &std::ffi::OsStr,
    ) -> TalosResult<Option<Self>> {
        Err(invalid())
    }

    #[cfg(unix)]
    pub(crate) fn read(
        config: &ConnectionsConfig,
        actor: &Actor,
        computer: &str,
        path: &std::ffi::OsStr,
    ) -> TalosResult<Option<Self>> {
        use crate::owned_file::read_owned;
        use serde::Deserialize;
        use std::path::PathBuf;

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

        let token = access_token(actor)?;
        let ca = talos_service::read_trusted_ca(config.trusted_ca_file.as_deref())?;
        let raw = read_owned(std::path::Path::new(path), true)?;
        let profile: Profile = serde_json::from_slice(&raw).map_err(|_| invalid())?;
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
        let Some(host) = hosts.next() else {
            return Ok(None);
        };
        if hosts.next().is_some() || (host.direct_origin.is_none() && host.direct_ca_file.is_some())
        {
            return Err(invalid());
        }
        let key = read_owned(&profile.signing_key_file, true)?;
        let device = EnrolledDevice::new(
            &key,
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
        let scope = EnrollmentScope {
            profile: sha256_bytes(&raw),
            signing_key: sha256_bytes(&key),
            ca: ca.as_deref().map(sha256_bytes),
        };
        let config = ComputerRouteConfig::new(
            &profile.control_origin,
            &profile.control_origin,
            profile.account_id,
            computer,
            profile.device_key_id,
            token,
        );
        Ok(Some(Self {
            scope,
            direct_trust: direct_ca.as_deref().map(sha256_bytes),
            config,
            device,
            ca,
            direct_ca,
        }))
    }
}
