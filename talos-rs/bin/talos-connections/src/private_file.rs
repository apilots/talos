//! Read bounded operator-owned files through a checked descriptor.
use std::path::Path;
use talos_error::{ErrorCode, TalosError, TalosResult};

fn invalid() -> TalosError {
    TalosError::new(ErrorCode::InvalidRequest,"Route configuration requires an absolute path to a bounded, private, regular file owned by the service or root.")
}

#[cfg(unix)]
pub(crate) fn read(path: &Path, max_bytes: u64) -> TalosResult<String> {
    use std::{
        fs::OpenOptions,
        io::Read,
        os::unix::fs::{MetadataExt, OpenOptionsExt},
    };

    if !path.is_absolute() {
        return Err(invalid());
    }
    // Validate the opened descriptor, even if the file was replaced during startup.
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)
        .map_err(|_| invalid())?;
    let meta = file.metadata().map_err(|_| invalid())?;
    // SAFETY: geteuid has no arguments or memory preconditions.
    let euid = unsafe { libc::geteuid() };
    if !meta.is_file()
        || meta.nlink() != 1
        || (meta.uid() != euid && meta.uid() != 0)
        || !matches!(meta.mode() & 0o7777, 0o400 | 0o600)
        || !(1..=max_bytes).contains(&meta.len())
    {
        return Err(invalid());
    }
    let mut token = String::new();
    file.take(max_bytes + 1)
        .read_to_string(&mut token)
        .map_err(|_| invalid())?;
    if token.len() as u64 != meta.len() {
        return Err(invalid());
    }
    Ok(token)
}

#[cfg(not(unix))]
pub(crate) fn read(_: &Path, _: u64) -> TalosResult<String> {
    Err(invalid())
}
