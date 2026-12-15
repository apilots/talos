//! Executable lookup for commands launched through the process PATH.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// Resolve a bare command name without invoking a shell or starting the process.
pub fn find_executable_on_path(command: &Path) -> Option<PathBuf> {
    if command.file_name() != Some(command.as_os_str()) {
        return None;
    }
    let path = std::env::var_os("PATH")?;
    #[cfg(windows)]
    {
        windows_executable(&path, command, std::env::var("PATHEXT").ok().as_deref())
    }
    #[cfg(not(windows))]
    executable(&path, command)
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
        if command.extension().is_some() {
            return candidate.is_file().then_some(candidate);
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
