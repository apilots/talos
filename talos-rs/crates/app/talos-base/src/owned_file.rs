//! Bounded, owner-checked, symlink-safe enrollment material.
use std::fs::OpenOptions;
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use talos_error::{ErrorCode, TalosError, TalosResult};
fn invalid() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "Invalid or unsafe Computer enrollment file.",
    )
}
pub(crate) fn read_owned(path: &Path, private: bool) -> TalosResult<Vec<u8>> {
    if !path.is_absolute() {
        return Err(invalid());
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)
        .map_err(|_| invalid())?;
    let meta = file.metadata().map_err(|_| invalid())?;
    // SAFETY: geteuid has no arguments or memory preconditions.
    let uid = unsafe { libc::geteuid() };
    const MAX_BYTES: u64 = 256 * 1024;
    if !meta.is_file()
        || meta.nlink() != 1
        || (meta.uid() != uid && meta.uid() != 0)
        || meta.mode() & 0o022 != 0
        || (private && !matches!(meta.mode() & 0o7777, 0o400 | 0o600))
        || !(1..=MAX_BYTES).contains(&meta.len())
    {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| invalid())?;
    if bytes.len() as u64 != meta.len() {
        return Err(invalid());
    }
    Ok(bytes)
}
