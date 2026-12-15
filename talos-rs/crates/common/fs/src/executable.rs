//! Executable lookup for commands launched through the process PATH.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// Resolve a bare command name without invoking a shell or starting the process.
pub fn find_executable_on_path(command: &Path) -> Option<PathBuf> {
    find_executable_in_env(command, &BTreeMap::new())
}

/// Resolve a bare command using the child's environment overrides before inherited values.
pub fn find_executable_in_env(command: &Path, env: &BTreeMap<String, String>) -> Option<PathBuf> {
    if command.file_name() != Some(command.as_os_str()) {
        return None;
    }
    #[cfg(windows)]
    {
        windows_executable_in_env(command, env)
    }
    #[cfg(not(windows))]
    {
        let path = env
            .get("PATH")
            .map(std::ffi::OsString::from)
            .or_else(|| std::env::var_os("PATH"))?;
        executable(&path, command)
    }
}

#[cfg(any(windows, test))]
fn windows_executable_in_env(command: &Path, env: &BTreeMap<String, String>) -> Option<PathBuf> {
    // Command applies overrides in iteration order with case-insensitive keys.
    let lookup = |name: &str| {
        env.iter()
            .rev()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| std::ffi::OsString::from(value))
            .or_else(|| std::env::var_os(name))
    };
    let path = lookup("PATH")?;
    let pathext = lookup("PATHEXT");
    windows_executable(&path, command, pathext.as_deref().and_then(OsStr::to_str))
}

#[cfg(not(windows))]
fn executable(path: &OsStr, command: &Path) -> Option<PathBuf> {
    std::env::split_paths(path)
        .map(|directory| directory.join(command))
        .find(|candidate| {
            candidate.metadata().is_ok_and(|metadata| {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
                }
                #[cfg(not(unix))]
                metadata.is_file()
            })
        })
}

#[cfg(any(windows, test))]
fn windows_executable(path: &OsStr, command: &Path, pathext: Option<&str>) -> Option<PathBuf> {
    let extensions = pathext
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(".COM;.EXE;.BAT;.CMD")
        .split(';')
        .map(str::trim)
        .filter(|ext| ext.starts_with('.') && ext.len() > 1 && !ext.contains(['/', '\\', ':']));
    std::env::split_paths(path).find_map(|directory| {
        let candidate = directory.join(command);
        if command.extension().is_some() && candidate.is_file() {
            return Some(candidate);
        }
        extensions
            .clone()
            .map(|ext| candidate.with_added_extension(&ext[1..]))
            .find(|file| file.is_file())
    })
}

#[cfg(test)]
#[path = "executable_tests.rs"]
mod tests;
