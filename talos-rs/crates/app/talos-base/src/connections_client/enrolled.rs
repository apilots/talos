//! Platform enrollment for the CLI, embedded runtime and native Desktop.
//! HTTPS clients share one durable signing identity per issuer and account.
//! An explicit profile remains authoritative when configured.

use std::{
    sync::{Arc, OnceLock},
    time::Duration,
};
use talos_config::ConnectionsConfig;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_sdk::computer_routes::{
    proof::{derive_host_key_ref, sha256_bytes},
    ComputerRouteConfig, EnrolledDevice, ReqwestRouteTransport,
};
use talos_sdk::AppServerClient;
use talos_service::Actor;

pub(crate) const PROFILE_ENV: &str = "TALOS_CONNECTIONS_ROUTE_CLIENT_FILE";

fn network_generation_sender() -> &'static tokio::sync::watch::Sender<u64> {
    static NETWORK_GENERATION: OnceLock<tokio::sync::watch::Sender<u64>> = OnceLock::new();
    NETWORK_GENERATION.get_or_init(|| tokio::sync::watch::channel(1u64).0)
}

/// Notify all enrolled Rust Computer route clients of a host network change
/// (Wi-Fi switch, VPN change, or power suspend/resume).
pub fn notify_network_change() {
    network_generation_sender().send_modify(|generation| {
        *generation = generation.saturating_add(1);
    });
}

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
    let origin = talos_sdk::GatewayClientConfig::parse_origin(&config.base_url)?;
    if Enrollment::enabled(&origin) {
        return Enrollment::load(config, actor, computer, &talos_config::resolve_talos_home())?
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

pub(crate) enum EnrollmentError {
    /// Target-specific problem (invalid target, duplicate/malformed host entry,
    /// or unreadable per-host direct CA). Must not disturb other targets or logins.
    Target(TalosError),
    /// Trust material for this login failed (CA bundle, profile, account mismatch,
    /// or signing key). Affects only this login's cached clients.
    LoginTrust(TalosError),
}

impl EnrollmentError {
    pub(crate) fn into_error(self) -> TalosError {
        match self {
            Self::Target(error) | Self::LoginTrust(error) => error,
        }
    }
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
    pub(crate) fn enabled(origin: &reqwest::Url) -> bool {
        (cfg!(unix) && origin.scheme() == "https") || std::env::var_os(PROFILE_ENV).is_some()
    }

    pub(crate) fn validate_target(computer: &str) -> TalosResult<()> {
        let trimmed = computer.trim();
        if trimmed.is_empty()
            || trimmed != computer
            || matches!(trimmed, "." | "..")
            || computer.contains(['\n', '\r', '\0'])
        {
            return Err(invalid());
        }
        Ok(())
    }

    pub(crate) fn load(
        config: &ConnectionsConfig,
        actor: &Actor,
        computer: &str,
        home: &std::path::Path,
    ) -> TalosResult<Option<Self>> {
        Self::load_classified(config, actor, computer, home).map_err(EnrollmentError::into_error)
    }

    pub(crate) fn load_classified(
        config: &ConnectionsConfig,
        actor: &Actor,
        computer: &str,
        home: &std::path::Path,
    ) -> Result<Option<Self>, EnrollmentError> {
        Self::validate_target(computer).map_err(EnrollmentError::Target)?;
        if let Some(path) = std::env::var_os(PROFILE_ENV) {
            return Self::read_classified(config, actor, computer, &path);
        }
        let token = access_token(actor).map_err(EnrollmentError::LoginTrust)?;
        let origin = talos_sdk::GatewayClientConfig::parse_origin(&config.base_url)
            .map_err(EnrollmentError::LoginTrust)?;
        if origin.scheme() != "https" || actor.auth_disabled || actor.user_id.trim().is_empty() {
            return Err(EnrollmentError::LoginTrust(
                TalosError::authorization_denied(),
            ));
        }
        let issuer = origin.origin().ascii_serialization();
        let ca = talos_service::read_trusted_ca(config.trusted_ca_file.as_deref())
            .map_err(EnrollmentError::LoginTrust)?;
        let identity = format!("{issuer}\n{}", actor.user_id);
        let key = device_key(home, &identity).map_err(EnrollmentError::LoginTrust)?;
        let device = EnrolledDevice::automatic(&key, computer.into())
            .map_err(|_| EnrollmentError::LoginTrust(invalid()))?;
        // The same signing identity may be encoded as either PKCS#8 version.
        let device_key_id = device.device_key_id();
        let scope = EnrollmentScope {
            profile: sha256_bytes(identity.as_bytes()),
            signing_key: sha256_bytes(device_key_id.as_bytes()),
            ca: ca.as_deref().map(sha256_bytes),
        };
        let config = ComputerRouteConfig::new(
            &issuer,
            &issuer,
            &actor.user_id,
            computer,
            device_key_id,
            token,
        );
        Ok(Some(Self {
            scope,
            direct_trust: None,
            config,
            device,
            ca,
            direct_ca: None,
        }))
    }

    pub(crate) fn connect(mut self) -> TalosResult<AppServerClient> {
        let transport = ReqwestRouteTransport::new(
            self.ca.as_deref(),
            self.direct_ca.as_deref(),
            None,
            Duration::from_secs(10),
        )?;
        self.config.network_observer = self
            .config
            .network_observer
            .with_external_trigger(network_generation_sender().subscribe());
        AppServerClient::connect_computer_routes(
            self.config,
            Arc::new(self.device),
            Arc::new(transport),
        )
    }

    #[cfg(not(unix))]
    fn read_classified(
        _: &ConnectionsConfig,
        _: &Actor,
        _: &str,
        _: &std::ffi::OsStr,
    ) -> Result<Option<Self>, EnrollmentError> {
        Err(EnrollmentError::LoginTrust(invalid()))
    }

    #[cfg(unix)]
    fn read_classified(
        config: &ConnectionsConfig,
        actor: &Actor,
        computer: &str,
        path: &std::ffi::OsStr,
    ) -> Result<Option<Self>, EnrollmentError> {
        use crate::owned_file::read_owned;
        use ring::signature::{Ed25519KeyPair, KeyPair};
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

        let token = access_token(actor).map_err(EnrollmentError::LoginTrust)?;
        let ca = talos_service::read_trusted_ca(config.trusted_ca_file.as_deref())
            .map_err(EnrollmentError::LoginTrust)?;
        let raw =
            read_owned(std::path::Path::new(path), true).map_err(EnrollmentError::LoginTrust)?;
        let profile: Profile =
            serde_json::from_slice(&raw).map_err(|_| EnrollmentError::LoginTrust(invalid()))?;
        let origin = reqwest::Url::parse(&config.base_url)
            .map_err(|_| EnrollmentError::LoginTrust(invalid()))?;
        if origin.origin().ascii_serialization() != profile.control_origin
            || profile.account_id != actor.user_id
            || actor.auth_disabled
            || origin.path() != "/"
            || origin.query().is_some()
            || origin.fragment().is_some()
            || !origin.username().is_empty()
            || origin.password().is_some()
        {
            return Err(EnrollmentError::LoginTrust(
                TalosError::authorization_denied(),
            ));
        }
        let key =
            read_owned(&profile.signing_key_file, true).map_err(EnrollmentError::LoginTrust)?;
        let pair =
            Ed25519KeyPair::from_pkcs8(&key).map_err(|_| EnrollmentError::LoginTrust(invalid()))?;
        if derive_host_key_ref(pair.public_key().as_ref()) != profile.device_key_id {
            return Err(EnrollmentError::LoginTrust(invalid()));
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
            return Err(EnrollmentError::Target(invalid()));
        }
        let device = EnrolledDevice::new(
            &key,
            &profile.device_key_id,
            host.computer_id,
            host.verification_key,
            host.direct_origin,
            host.tunnel_zone,
        )
        .map_err(|_| EnrollmentError::Target(invalid()))?;
        let direct_ca = host
            .direct_ca_file
            .map(|p| read_owned(&p, false))
            .transpose()
            .map_err(EnrollmentError::Target)?;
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

#[cfg(unix)]
fn device_key(home: &std::path::Path, identity: &str) -> TalosResult<Vec<u8>> {
    use pkcs8::{
        der::{zeroize::Zeroizing, Encode},
        PrivateKeyInfo,
    };
    use ring::{rand::SystemRandom, signature::Ed25519KeyPair};
    use std::fs;
    use std::io::{ErrorKind, Write};
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    use talos_sdk::computer_routes::proof::sha256_base64url;

    // Never follow a replacement directory or write a secret to a shared home.
    let directory = home.join("connection-devices");
    if !home.is_absolute() {
        return Err(invalid());
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(home)
        .map_err(|_| invalid())?;
    let meta = home.symlink_metadata().map_err(|_| invalid())?;
    // SAFETY: geteuid takes no arguments and has no preconditions.
    let uid = unsafe { libc::geteuid() };
    if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o022 != 0 {
        return Err(invalid());
    }
    if let Err(error) = fs::DirBuilder::new().mode(0o700).create(&directory) {
        if error.kind() != ErrorKind::AlreadyExists {
            return Err(invalid());
        }
    }
    let meta = directory.symlink_metadata().map_err(|_| invalid())?;
    if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
        return Err(invalid());
    }
    let path = directory.join(format!("{}.pk8", sha256_base64url(identity.as_bytes())));
    match path.symlink_metadata() {
        Ok(_) => (),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            // Publish once, after a complete write. A concurrent CLI or Desktop
            // process must adopt the winner's key, never replace it.
            let key =
                Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).map_err(|_| invalid())?;
            // WebCrypto imports PKCS#8 v1. Omit the optional v2 public key
            // only for a new file, preserving the seed and algorithm.
            let mut info = PrivateKeyInfo::try_from(key.as_ref()).map_err(|_| invalid())?;
            info.public_key = None;
            let encoded = Zeroizing::new(info.to_der().map_err(|_| invalid())?);
            let mut file = tempfile::NamedTempFile::new_in(&directory).map_err(|_| invalid())?;
            file.write_all(&encoded).map_err(|_| invalid())?;
            file.as_file().sync_all().map_err(|_| invalid())?;
            if let Err(error) = file.persist_noclobber(&path) {
                if error.error.kind() != ErrorKind::AlreadyExists {
                    return Err(invalid());
                }
            }
        }
        Err(_) => return Err(invalid()),
    }
    // The Electron main process atomically publishes the same identity
    // with link/unlink. Never accept a key while a second link exists.
    for _ in 0..5 {
        if !path.symlink_metadata().is_ok_and(|meta| meta.nlink() == 2) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    crate::owned_file::read_owned(&path, true)
}

#[cfg(not(unix))]
fn device_key(_: &std::path::Path, _: &str) -> TalosResult<Vec<u8>> {
    Err(invalid())
}
