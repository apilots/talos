//! Worker-local persisted catalog snapshot for ACP Providers.
//!
//! Stores only sanitized [`talos_types::ModelListResponse`] observations
//! (model capabilities, permission modes, and redacted account/quota status).

use std::path::{Path, PathBuf};

use talos_types::ModelListResponse;

fn snapshot_path(state_root: &Path, provider_id: &str, scope: [u8; 32]) -> PathBuf {
    let mut hex = String::with_capacity(16);
    for byte in &scope[..8] {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    let safe_provider: String = provider_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    state_root
        .join("acp")
        .join(safe_provider)
        .join(format!("catalog-{hex}.json"))
}

pub(crate) fn load(
    state_root: &Path,
    provider_id: &str,
    scope: [u8; 32],
) -> Option<ModelListResponse> {
    let path = snapshot_path(state_root, provider_id, scope);
    let bytes = std::fs::read(&path).ok()?;
    match serde_json::from_slice::<ModelListResponse>(&bytes) {
        Ok(catalog) => Some(catalog),
        Err(error) => {
            tracing::warn!(path = %path.display(), %error, "Ignoring invalid ACP catalog snapshot");
            None
        }
    }
}

pub(crate) fn save(
    state_root: &Path,
    provider_id: &str,
    scope: [u8; 32],
    catalog: &ModelListResponse,
) {
    let path = snapshot_path(state_root, provider_id, scope);
    let Some(parent) = path.parent() else {
        return;
    };
    if let Err(error) = std::fs::create_dir_all(parent) {
        tracing::warn!(path = %parent.display(), %error, "Could not create ACP snapshot directory");
        return;
    }
    let Ok(bytes) = serde_json::to_vec(catalog) else {
        return;
    };
    let tmp = path.with_extension("json.tmp");
    if let Err(error) = std::fs::write(&tmp, &bytes) {
        tracing::warn!(path = %tmp.display(), %error, "Could not write ACP catalog snapshot");
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    if let Err(error) = std::fs::rename(&tmp, &path) {
        tracing::warn!(path = %path.display(), %error, "Could not commit ACP catalog snapshot");
        let _ = std::fs::remove_file(&tmp);
    }
}
