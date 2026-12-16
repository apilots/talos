//! Admit compatible local clients before configuration or database preparation.
use super::{
    compare_product_versions, load_state, parse_version, UPGRADE_DIR, UPGRADE_LOCK_FILE,
    UPGRADE_STATE_FILE,
};
use semver::Version;
use serde::{Deserialize, Serialize};
use talos_config::TalosPaths;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_fs::{std_fs, FileLock, FileSystem};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LocalProduct {
    Desktop,
    Server,
    Tui,
    #[serde(rename = "app-server")]
    AppServer,
}

#[must_use]
#[derive(Debug)]
pub enum ClientAccess {
    /// Drop only after the client has stopped using this home.
    Granted(FileLock),
    RequiresVersion(String),
    Busy(String),
    RequiresHostUpgrade(String),
}

impl LocalProduct {
    pub fn app_server() -> Self {
        if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--desktop-host")) {
            Self::Desktop
        } else {
            Self::AppServer
        }
    }

    pub fn enter(self) -> TalosResult<ClientAccess> {
        self.admit(
            &TalosPaths::resolve(),
            &parse_version(env!("CARGO_PKG_VERSION"), "client version")?,
        )
    }

    fn admit(self, paths: &TalosPaths, current: &Version) -> TalosResult<ClientAccess> {
        let fs = std_fs();
        let dir = paths.talos_home.join(UPGRADE_DIR);
        // Serialize admission and the exclusive-to-shared handoff with state writes.
        let _guard = fs.with_file_lock(&dir.join(UPGRADE_LOCK_FILE))?;
        let active = dir.join("clients.lock");
        let state_path = dir.join(UPGRADE_STATE_FILE);
        let state = load_state(&state_path)?;
        if let Some(state) = &state {
            let required = state
                .pending_version
                .as_ref()
                .unwrap_or(&state.product_version);
            let order = compare_product_versions(required, current);
            let managed =
                state.products.contains(&Self::Server) || state.products.contains(&Self::Desktop);
            let guest = managed && matches!(self, Self::Tui | Self::AppServer);
            if guest && state.pending_version.is_some() {
                return Ok(ClientAccess::RequiresHostUpgrade(required.to_string()));
            }
            if order.is_gt() || (order.is_lt() && guest) {
                return Ok(ClientAccess::RequiresVersion(required.to_string()));
            }
        }
        // Only live holders count. The first client after a crash replaces stale metadata.
        if let Some(writer) = fs.try_file_lock(&active)? {
            writer.overwrite(current.to_string().as_bytes())?;
        } else {
            let version = fs.read_file(&active)?.unwrap_or_default();
            let running = parse_version(&version, "running Talos client version")?;
            if &running != current {
                return Ok(ClientAccess::Busy(version));
            }
        }
        let lease = fs.try_shared_file_lock(&active)?.ok_or_else(|| {
            TalosError::new(
                ErrorCode::InvalidRequest,
                "Could not reserve the Talos data directory. Retry startup.",
            )
        })?;
        // SQL and config changes precede the final ledger commit. After a crash
        // a previous binary must not reopen partially upgraded data.
        if let Some(mut state) = state {
            if &state.product_version != current {
                state.pending_version = Some(current.clone());
                state.products.insert(self);
                super::write_state(&state_path, &state)?;
            }
        }
        Ok(ClientAccess::Granted(lease))
    }
}

#[cfg(test)]
#[path = "clients_tests.rs"]
mod tests;
