//! Local ACP tools. Discovery and launch never run npm or wait for installation.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use talos_fs::find_executable_in_env;
use talos_types::AgentProviderUnavailableReason as Reason;

mod installer;
mod registry;
pub use registry::{CLAUDE, CODEX, PI};

/// A pinned npm adapter for a locally installed CLI.
pub struct Adapter {
    pub command: &'static str,
    cli: &'static str,
    package: &'static str,
    version: &'static str,
}

impl Adapter {
    pub(crate) fn matches(&self, name: &str, version: &str) -> bool {
        self.package == name && self.version == version
    }

    fn directory(&self, home: &Path) -> PathBuf {
        home.join("tool-bin/acp")
            .join(self.command)
            .join(self.version)
    }

    /// Append only to this default launch. A user installation always wins.
    /// The directory may appear after the runtime has already composed its routes.
    pub fn extend_path(&self, home: &Path, env: &mut BTreeMap<String, String>) {
        let Some(path) = env.get("PATH") else { return };
        if let Ok(path) = std::env::join_paths(
            std::env::split_paths(path)
                .filter(|entry| !entry.as_os_str().is_empty())
                .chain([self.directory(home).join("node_modules/.bin")]),
        ) {
            if let Ok(path) = path.into_string() {
                env.insert("PATH".into(), path);
            }
        }
    }

    /// Check both PATH and the published cache using the normal executable rules.
    pub fn discover(&self, home: &Path, env: &BTreeMap<String, String>) -> Option<Reason> {
        if env.get("PATH").is_none_or(String::is_empty) {
            return Some(Reason::MissingCli);
        }
        let found = |name: &str| find_executable_in_env(name.as_ref(), env).is_some();
        if !found(self.cli) {
            return Some(Reason::MissingCli);
        }
        if found(self.command) {
            return None;
        }
        if !found("node") {
            return Some(Reason::MissingNode);
        }
        if self.cached(&self.directory(home)) {
            return None;
        }
        Some(if found("npm") {
            Reason::MissingAdapter
        } else {
            Reason::MissingNpm
        })
    }

    fn cached(&self, directory: &Path) -> bool {
        let Some(path) = directory
            .join("node_modules/.bin")
            .to_str()
            .map(str::to_owned)
        else {
            return false;
        };
        find_executable_in_env(
            self.command.as_ref(),
            &BTreeMap::from([("PATH".into(), path)]),
        )
        .is_some()
    }
}

#[cfg(test)]
mod tests;
