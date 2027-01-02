//! Local persisted catalog snapshot for ACP Providers.
//!
//! Stores only sanitized [`talos_types::ModelListResponse`] observations
//! (model capabilities and permission modes, without account or quota data)
//! via [`talos_fs::write_json_pretty_with`].

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use talos_fs::{FilePermissions, WriteOptions};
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
        .join(format!("catalog-v3-{hex}.json"))
}

pub(crate) fn now_millis() -> Option<i64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
}

pub(crate) fn is_fresh(catalog: &ModelListResponse, now_ms: i64, ttl: Duration) -> bool {
    let Some(refreshed_at) = catalog.refreshed_at else {
        return false;
    };
    let ttl_ms = i64::try_from(ttl.as_millis()).unwrap_or(i64::MAX);
    now_ms >= refreshed_at && now_ms.saturating_sub(refreshed_at) < ttl_ms
}

pub(crate) fn load(
    state_root: &Path,
    provider_id: &str,
    scope: [u8; 32],
) -> Option<ModelListResponse> {
    let path = snapshot_path(state_root, provider_id, scope);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            talos_logging::report_error(
                &talos_error::TalosError::internal_with_source(
                    "Could not read ACP catalog snapshot",
                    error,
                )
                .context(format!("ACP provider={provider_id} snapshot_read")),
            );
            return None;
        }
    };
    match serde_json::from_slice::<ModelListResponse>(&bytes) {
        Ok(mut catalog) => {
            catalog.accounts.clear();
            Some(catalog)
        }
        Err(error) => {
            talos_logging::report_error(
                &talos_error::TalosError::internal("Invalid ACP catalog snapshot").context(
                    format!(
                        "ACP provider={provider_id} snapshot_decode category={:?}",
                        error.classify()
                    ),
                ),
            );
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
    let options = WriteOptions::default().with_permissions(FilePermissions::unix(0o600));
    if let Err(error) = talos_fs::write_json_pretty_with(&path, catalog, options) {
        talos_logging::report_error(
            &error.context(format!("ACP provider={provider_id} snapshot_write")),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use talos_types::{ModelInfo, ModelRef, ModelSelection, ProviderModelConfig};

    fn catalog_with_models(count: usize, refreshed_at: Option<i64>) -> ModelListResponse {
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
            accounts: Vec::new(),
            refreshed_at,
        }
    }

    #[test]
    fn concurrent_saves_always_publish_valid_complete_snapshots() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = Arc::new(dir.path().to_path_buf());
        let scope = [7u8; 32];
        let small = catalog_with_models(2, Some(1000));
        let large = catalog_with_models(40, Some(2000));
        save(&root, "codex", scope, &small);

        let handles: Vec<_> = (0..8)
            .map(|i| {
                let root = Arc::clone(&root);
                let expected_small = small.clone();
                let expected_large = large.clone();
                let to_write = if i % 2 == 0 {
                    small.clone()
                } else {
                    large.clone()
                };
                std::thread::spawn(move || {
                    for _ in 0..10 {
                        save(&root, "codex", scope, &to_write);
                        let loaded = load(&root, "codex", scope)
                            .expect("seeded snapshot must remain readable");
                        assert!(
                            loaded == expected_small || loaded == expected_large,
                            "loaded snapshot must match one complete fixture"
                        );
                    }
                })
            })
            .collect();
        for handle in handles {
            handle.join().expect("writer thread");
        }
        let final_loaded = load(&root, "codex", scope).expect("published snapshot");
        assert!(final_loaded == small || final_loaded == large);
    }

    #[test]
    fn snapshot_freshness_respects_ttl() {
        let now = 100_000_000;
        let ttl = Duration::from_secs(talos_config::AcpConfig::default().model_catalog_ttl_secs);
        let fresh = catalog_with_models(1, Some(now - 86_399_999));
        let expired = catalog_with_models(1, Some(now - 86_400_000));
        let unstamped = catalog_with_models(1, None);
        assert!(!is_fresh(
            &catalog_with_models(1, Some(now)),
            now,
            Duration::ZERO
        ));
        assert!(is_fresh(&fresh, now, ttl));
        assert!(!is_fresh(&expired, now, ttl));
        assert!(!is_fresh(&unstamped, now, ttl));
    }
}
