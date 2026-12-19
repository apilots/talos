//! Worker-local persisted catalog snapshot for ACP Providers.
//!
//! Stores only sanitized [`talos_types::ModelListResponse`] observations
//! (model capabilities, permission modes, and redacted account/quota status).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use talos_types::ModelListResponse;

static NEXT_TMP_ID: AtomicU64 = AtomicU64::new(0);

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
    let pid = std::process::id();
    let seq = NEXT_TMP_ID.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".catalog-{pid}-{seq}.tmp"));
    let mut open = std::fs::OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        open.mode(0o600);
    }
    let write_result = open.open(&tmp).and_then(|mut file| {
        use std::io::Write as _;
        file.write_all(&bytes)?;
        file.sync_all()
    });
    if let Err(error) = write_result {
        tracing::warn!(path = %tmp.display(), %error, "Could not write ACP catalog snapshot");
        let _ = std::fs::remove_file(&tmp);
        return;
    }
    if let Err(error) = std::fs::rename(&tmp, &path) {
        tracing::warn!(path = %path.display(), %error, "Could not commit ACP catalog snapshot");
        let _ = std::fs::remove_file(&tmp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use talos_types::{ModelInfo, ModelRef, ModelSelection, ProviderModelConfig};

    fn catalog_with_models(count: usize) -> ModelListResponse {
        let models = (0..count)
            .map(|i| {
                let mut m = ProviderModelConfig::new(format!("model-{i}"));
                m.name = format!("Model {i}");
                ModelInfo::from_provider_model("test", m)
            })
            .collect();
        ModelListResponse {
            permission_modes: Vec::new(),
            default_permission_mode: None,
            agent_capabilities: None,
            agent_input: Vec::new(),
            models,
            default_model_selection: ModelSelection {
                model_ref: ModelRef {
                    provider: "test".into(),
                    id: "model-0".into(),
                },
                reasoning_effort: None,
                agent_options: None,
            },
            agent_options: Vec::new(),
            account_status: None,
            refreshed_at: Some(count as i64),
        }
    }

    #[test]
    fn concurrent_saves_always_publish_valid_complete_snapshots() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = Arc::new(dir.path().to_path_buf());
        let scope = [7u8; 32];
        let handles: Vec<_> = (0..8)
            .map(|i| {
                let root = Arc::clone(&root);
                let catalog = catalog_with_models(if i % 2 == 0 { 2 } else { 40 });
                std::thread::spawn(move || {
                    for _ in 0..10 {
                        save(&root, "codex", scope, &catalog);
                        if let Some(loaded) = load(&root, "codex", scope) {
                            assert!(loaded.models.len() == 2 || loaded.models.len() == 40);
                        }
                    }
                })
            })
            .collect();
        for handle in handles {
            handle.join().expect("writer thread");
        }
        let final_loaded = load(&root, "codex", scope).expect("published snapshot");
        assert!(final_loaded.models.len() == 2 || final_loaded.models.len() == 40);
    }
}
