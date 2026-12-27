//! Local account environment and executable paths for local Bash and Grep.

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::{env, fs};

use talos_config::ToolEnvironmentConfig;
use talos_error::{TalosError, TalosResult};
use talos_tools_sandbox::{
    AbsolutePathBuf, MAX_ENVIRONMENT_BYTES, MAX_ENVIRONMENT_ENTRIES, MAX_ENVIRONMENT_KEY_BYTES,
    MAX_ENVIRONMENT_VALUE_BYTES,
};

mod ripgrep;
pub(crate) use ripgrep::RipgrepRecovery;

/// Immutable account environment for the local execution runtime. Construct at
/// startup from trusted operator configuration, not from an invocation or client.
#[derive(Clone)]
pub struct ToolEnvironment {
    configured: Vec<PathBuf>,
    implicit: Vec<PathBuf>,
    variables: Arc<BTreeMap<String, String>>,
    packaged_ripgrep: bool,
    ripgrep_recovery: Option<Arc<RipgrepRecovery>>,
}

impl ToolEnvironment {
    /// Capture the account exports once and merge its PATH with trusted entries.
    /// Probe failures use only the configured and inherited entries; no global state is changed.
    pub async fn discover(configured: &[PathBuf], workspace_root: &Path) -> Self {
        let inherited = env::var_os("PATH");
        let result = probe::discover_environment(inherited.as_deref(), workspace_root).await;
        match &result {
            Ok(variables) => tracing::info!(
                os = env::consts::OS,
                variable_count = variables.len(),
                "Tool environment discovered"
            ),
            Err(reason) => tracing::warn!(
                os = env::consts::OS,
                ?reason,
                "Tool environment discovery unavailable; using configured and inherited entries"
            ),
        }
        Self::from_discovery(configured, result.unwrap_or_default(), inherited.as_deref())
    }

    pub(crate) fn from_discovery(
        configured: &[PathBuf],
        variables: BTreeMap<String, String>,
        inherited: Option<&OsStr>,
    ) -> Self {
        let mut variables = talos_tools_sandbox::filter_inherited_tool_environment(variables);
        let discovered = variables.remove("PATH");
        let mut environment =
            Self::assemble(configured, discovered.as_deref().map(OsStr::new), inherited);
        variables.retain(|name, _| {
            !name.to_ascii_uppercase().starts_with("TALOS_")
                && !name.eq_ignore_ascii_case("ZDOTDIR")
        });
        environment.variables = Arc::new(variables);
        environment
    }

    pub(crate) fn inherited() -> Self {
        Self::assemble(&[], None, env::var_os("PATH").as_deref())
    }

    pub(crate) fn assemble(
        configured: &[PathBuf],
        discovered: Option<&OsStr>,
        inherited: Option<&OsStr>,
    ) -> Self {
        let valid = |path: &PathBuf| ToolEnvironmentConfig::is_valid_path_entry(path);
        Self {
            configured: configured
                .iter()
                .filter(|path| valid(path))
                .cloned()
                .collect(),
            implicit: [discovered, inherited]
                .into_iter()
                .flatten()
                .flat_map(env::split_paths)
                .filter(valid)
                .collect(),
            variables: Arc::new(BTreeMap::new()),
            packaged_ripgrep: false,
            ripgrep_recovery: None,
        }
    }

    /// Marks a product image that supplies ripgrep at build time. Set by the
    /// trusted composition root, never by a tool invocation.
    pub fn with_packaged_ripgrep(mut self) -> Self {
        self.packaged_ripgrep = true;
        self
    }

    /// Enables the native, user-approved route under the runtime's private home.
    /// The managed directory is searched after configured, discovered and
    /// inherited paths, so an installed system executable keeps precedence.
    pub fn with_native_ripgrep(mut self, home: &Path, hostname: Option<&str>) -> Self {
        self.ripgrep_recovery = RipgrepRecovery::new(home, hostname).map(Arc::new);
        self
    }

    pub(crate) fn ripgrep_recovery(&self) -> Option<&RipgrepRecovery> {
        self.ripgrep_recovery.as_deref()
    }

    pub(crate) fn packaged_ripgrep(&self) -> bool {
        self.packaged_ripgrep
    }

    pub(crate) fn missing_ripgrep(packaged: bool) -> talos_error::TalosError {
        let message = if packaged {
            "The packaged image should already contain ripgrep (rg). Check its PATH (including agent.kernel.tools.environment.path_prepend), or rebuild or replace the image."
        } else {
            "Grep requires ripgrep (rg) in the execution environment. Install ripgrep there, or add its executable directory to agent.kernel.tools.environment.path_prepend, then restart Talos."
        };
        talos_error::TalosError::new(talos_error::ErrorCode::ResourceNotFound, message)
    }

    /// Reuse the filtered executable path without forwarding shell exports to providers.
    pub fn executable_path(&self, workspace_roots: &[&Path]) -> String {
        self.search_path(workspace_roots).path
    }

    pub(crate) fn search_path(&self, workspace_roots: &[&Path]) -> ToolSearchPath {
        let workspace_roots: Vec<_> = workspace_roots
            .iter()
            .flat_map(|root| {
                [
                    AbsolutePathBuf::new(root.to_path_buf()).ok(),
                    root.canonicalize()
                        .ok()
                        .and_then(|path| AbsolutePathBuf::new(path).ok()),
                ]
            })
            .flatten()
            .collect();
        let implicit = self.implicit.iter().map(PathBuf::as_path).chain(
            self.ripgrep_recovery()
                .filter(|recovery| recovery.directory_is_current())
                .map(RipgrepRecovery::root),
        );
        let mut seen = HashSet::new();
        let entries = self
            .configured
            .iter()
            .map(PathBuf::as_path)
            .chain(implicit.filter(|path| outside_workspace(path, &workspace_roots)));
        let path = env::join_paths(entries.filter(|path| seen.insert(path.as_os_str())))
            .expect("validated native PATH entries are joinable")
            .into_string()
            .expect("validated PATH entries are UTF-8");
        // Some shells search the working directory when PATH is empty.
        #[cfg(unix)]
        if path.is_empty() {
            return ToolSearchPath {
                path: "/dev/null".into(),
                variables: self.variables.clone(),
            };
        }
        ToolSearchPath {
            path,
            variables: self.variables.clone(),
        }
    }
}

fn outside_workspace(path: &Path, roots: &[AbsolutePathBuf]) -> bool {
    roots.is_empty()
        || path.canonicalize().is_ok_and(|canonical| {
            let normalized = AbsolutePathBuf::new(path.to_owned());
            roots.iter().all(|root| {
                !canonical.starts_with(root.as_path())
                    && normalized
                        .as_ref()
                        .is_ok_and(|path| !path.as_path().starts_with(root.as_path()))
            })
        })
}

pub(crate) struct ToolSearchPath {
    path: String,
    variables: Arc<BTreeMap<String, String>>,
}

impl ToolSearchPath {
    pub(crate) fn as_str(&self) -> &str {
        &self.path
    }

    pub(crate) fn apply_environment(
        &self,
        environment: &mut BTreeMap<String, String>,
    ) -> TalosResult<()> {
        environment.extend(
            self.variables
                .iter()
                .map(|(key, value)| (key.clone(), value.clone())),
        );
        environment.insert("PATH".to_owned(), self.path.clone());
        limit_environment(environment)
    }

    pub(crate) fn resolve(&self, program: &str) -> Option<PathBuf> {
        let path = Path::new(program);
        if path.is_absolute() {
            return is_executable(path).then(|| path.to_path_buf());
        }
        if !matches!(path.components().next(), Some(Component::Normal(name)) if name == path.as_os_str())
        {
            return None;
        }
        env::split_paths(OsStr::new(self.as_str()))
            .filter(|directory| directory.is_absolute())
            .map(|directory| directory.join(path))
            .find(|candidate| is_executable(candidate))
    }
}

/// Bound the final inherited and captured exports before constructing tool commands.
fn limit_environment(environment: &mut BTreeMap<String, String>) -> TalosResult<()> {
    let required = |name: &str| matches!(name, "PATH" | "HOME" | "SHELL" | "USER" | "LOGNAME");
    let failure = || {
        TalosError::new(
            talos_error::ErrorCode::ToolExecutionFailed,
            concat!(
                "The required tool environment exceeds sandbox limits. ",
                "Correct its environment and restart Talos."
            ),
        )
    };
    let mut entries = 0;
    let mut bytes = 0;
    for (name, value) in environment.iter().filter(|(name, _)| required(name)) {
        if value.len() > MAX_ENVIRONMENT_VALUE_BYTES {
            return Err(
                failure().context(format!("required environment value exceeds limit: {name}"))
            );
        }
        entries += 1;
        bytes += name.len() + value.len();
    }
    // The sandbox compiler replaces TMPDIR and adds xcrun_nocache on macOS;
    // Bash can replace TERM for a TTY. Reserve their final entries and bytes.
    // TMPDIR conservatively reserves the largest SPI-valid path because its
    // private directory is created later by the sandbox compiler.
    let injections = [
        ("TMPDIR", MAX_ENVIRONMENT_VALUE_BYTES),
        ("TERM", "xterm-256color".len()),
        ("xcrun_nocache", "1".len()),
        // Host launch values are applied after the ordinary export filter.
        ("TALOS_HOME", MAX_ENVIRONMENT_VALUE_BYTES),
        ("TALOS_GATEWAY_URL", "https://127.0.0.1:65535".len()),
        ("TALOS_SYSTEM_TOKEN", 128),
    ];
    for (name, value_bytes) in injections {
        entries += 1;
        bytes += name.len() + value_bytes;
    }
    if entries > MAX_ENVIRONMENT_ENTRIES || bytes > MAX_ENVIRONMENT_BYTES {
        return Err(failure()
            .context("required environment and sandbox injections exceed the environment budget"));
    }
    let mut omitted_count = 0;
    environment.retain(|name, value| {
        if required(name) {
            return true;
        }
        let (added_entries, added_bytes) = injections
            .iter()
            .find_map(|(key, reserved)| (*key == name.as_str()).then_some(*reserved))
            .map_or((1, name.len() + value.len()), |reserved| {
                (0, value.len().saturating_sub(reserved))
            });
        let reason = if name.len() > MAX_ENVIRONMENT_KEY_BYTES {
            Some("key_bytes")
        } else if value.len() > MAX_ENVIRONMENT_VALUE_BYTES {
            Some("value_bytes")
        } else if entries + added_entries > MAX_ENVIRONMENT_ENTRIES {
            Some("entry_count")
        } else if bytes + added_bytes > MAX_ENVIRONMENT_BYTES {
            Some("total_bytes")
        } else {
            None
        };
        if let Some(reason) = reason {
            omitted_count += 1;
            tracing::debug!(
                name,
                reason,
                "Tool export omitted because it exceeds sandbox environment limits"
            );
            false
        } else {
            entries += added_entries;
            bytes += added_bytes;
            true
        }
    });
    if omitted_count > 0 {
        tracing::warn!(
            omitted_count,
            "Tool exports omitted because they exceed sandbox environment limits"
        );
    }
    Ok(())
}

fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = fs::metadata(path) else {
        return false;
    };
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let Ok(path) = CString::new(path.as_os_str().as_bytes()) else {
            return false;
        };
        // SAFETY: path is a live NUL-terminated string. Test execute access using
        // the process effective UID/GID, including ACLs, not just file mode bits.
        metadata.is_file()
            && unsafe {
                libc::faccessat(libc::AT_FDCWD, path.as_ptr(), libc::X_OK, libc::AT_EACCESS)
            } == 0
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    metadata.is_file()
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod probe;

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod probe {
    use super::{BTreeMap, OsStr, Path};

    pub(super) async fn discover_environment(
        _: Option<&OsStr>,
        _: &Path,
    ) -> Result<BTreeMap<String, String>, &'static str> {
        Err("unsupported_os")
    }
}

#[cfg(test)]
#[path = "environment_tests.rs"]
mod tests;
