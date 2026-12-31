//! Operator-approved device keys. Clients may never self-enroll via route requests.
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    time::Duration,
};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use talos_connections::{ConnectionsServer, RouteControl};
use talos_error::{ErrorCode, TalosError, TalosResult};
use tokio_util::sync::CancellationToken;

type Approvals = BTreeSet<(String, String)>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Device {
    owner_user_id: String,
    device_key_id: String,
    public_key: String,
}

fn invalid() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "Invalid Connections route device approval file or missing route control.",
    )
}

fn parse(data: &str) -> TalosResult<Approvals> {
    let devices: Vec<Device> = serde_json::from_str(data).map_err(|_| invalid())?;
    let mut approvals = Approvals::new();
    for d in devices {
        let public = URL_SAFE_NO_PAD
            .decode(d.public_key)
            .map_err(|_| invalid())?;
        if public.len() != 32
            || d.owner_user_id.trim().is_empty()
            || d.owner_user_id.trim() != d.owner_user_id
            || d.device_key_id
                != format!(
                    "ed25519:{}",
                    URL_SAFE_NO_PAD.encode(&Sha256::digest(public)[..16])
                )
            || !approvals.insert((d.owner_user_id, d.device_key_id))
        {
            return Err(invalid());
        }
    }
    Ok(approvals)
}

fn load(path: &Path) -> TalosResult<Approvals> {
    parse(&super::private_file::read(path, 1 << 20)?)
}

fn reconcile(
    control: &RouteControl,
    current: &mut Approvals,
    desired: Approvals,
) -> TalosResult<()> {
    for (owner, key) in current.difference(&desired) {
        control.revoke_device(owner, key);
    }
    current.retain(|pair| desired.contains(pair));
    for pair in desired {
        if !current.contains(&pair) {
            control
                .approve_device(&pair.0, &pair.1)
                .map_err(|_| invalid())?;
            // Keep successful additions revocable even if a later entry fails.
            current.insert(pair);
        }
    }
    Ok(())
}

pub(super) fn approval_path(
    configured: Option<std::ffi::OsString>,
    requires_approval: bool,
) -> TalosResult<Option<PathBuf>> {
    match configured {
        Some(path) => {
            let path = PathBuf::from(path);
            // Validate before migrations or provider recovery. Re-read before serving.
            load(&path)?;
            Ok(Some(path))
        }
        None if requires_approval => Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Explicit routes require TALOS_CONNECTIONS_ROUTE_DEVICES_FILE.",
        )),
        None => Ok(None),
    }
}

pub(super) fn watch(
    server: &ConnectionsServer,
    path: PathBuf,
    shutdown: CancellationToken,
) -> TalosResult<()> {
    let control = server.route_control().ok_or_else(invalid)?;
    let mut current = Approvals::new();
    reconcile(&control, &mut current, load(&path)?)?;
    tokio::spawn(async move {
        loop {
            tokio::select! {
                ()=shutdown.cancelled()=>break,
                ()=tokio::time::sleep(Duration::from_secs(2))=>{}
            }
            let path = path.clone();
            let next = tokio::task::spawn_blocking(move || load(&path)).await;
            let Ok(Ok(desired)) = next else {
                if !current.is_empty() {
                    tracing::warn!(
                        "Route device file unavailable or invalid, withdrawing approvals"
                    );
                }
                let _ = reconcile(&control, &mut current, Approvals::new());
                continue;
            };
            if reconcile(&control, &mut current, desired).is_err() {
                tracing::warn!("Failed to reconcile route device approvals");
            }
        }
    });
    Ok(())
}
