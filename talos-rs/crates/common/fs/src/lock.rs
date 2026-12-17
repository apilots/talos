//! Advisory file locks held through an open descriptor.

use std::fs::File;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use fs4::{FileExt, TryLockError};
use talos_error::TalosResult;

use super::{create_parent_dir, open_lock_file, storage_error};

/// Advisory file lock released on drop or explicit unlock.
#[derive(Debug)]
pub struct FileLock {
    pub(crate) path: PathBuf,
    pub(crate) file: Option<File>,
}

impl FileLock {
    /// Replace this lock file's bytes without renaming it.
    ///
    /// The advisory lock is tied to this open file description. A replace that
    /// writes a new inode would drop the lock, so callers that store holder
    /// metadata must overwrite the locked descriptor in place.
    pub fn overwrite(&self, bytes: &[u8]) -> TalosResult<()> {
        let mut writer = self.duplicate()?;
        writer.seek(SeekFrom::Start(0)).map_err(|err| {
            let diagnostic = format!("rewind lock file `{}`: {err}", self.path.display());
            storage_error("rewind lock file", err).context(diagnostic)
        })?;
        writer.set_len(0).map_err(|err| {
            let diagnostic = format!("truncate lock file `{}`: {err}", self.path.display());
            storage_error("truncate lock file", err).context(diagnostic)
        })?;
        writer.write_all(bytes).map_err(|err| {
            let diagnostic = format!("write lock file `{}`: {err}", self.path.display());
            storage_error("write lock file", err).context(diagnostic)
        })?;
        Ok(())
    }

    fn duplicate(&self) -> TalosResult<File> {
        let file = self
            .file
            .as_ref()
            .ok_or_else(|| talos_error::TalosError::internal("File lock is no longer held."))?;
        file.try_clone().map_err(|err| {
            let diagnostic = format!("clone lock file `{}`: {err}", self.path.display());
            storage_error("clone lock file", err).context(diagnostic)
        })
    }

    /// Keep a lease alive across abrupt parent death, including in helpers
    /// that redirect standard streams. Normal guard drop still unlocks it.
    #[cfg(unix)]
    pub fn inherit_on_spawn(&self, command: &mut std::process::Command) -> TalosResult<()> {
        use std::os::{fd::AsRawFd, unix::process::CommandExt};

        let file = self.duplicate()?;
        // SAFETY: The closure owns the descriptor. Only the child duplicates it,
        // using async-signal-safe fcntl and reading errno on failure. F_DUPFD
        // picks a free non-stdio descriptor without close-on-exec, leaving all
        // descriptors in the multithreaded parent close-on-exec.
        unsafe {
            command.pre_exec(move || {
                if libc::fcntl(file.as_raw_fd(), libc::F_DUPFD, 3) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        Ok(())
    }

    /// Release the lock before the guard is dropped.
    pub fn unlock(mut self) -> TalosResult<()> {
        let Some(file) = self.file.take() else {
            return Ok(());
        };
        FileExt::unlock(&file).map_err(|err| {
            let diagnostic = format!("unlock file `{}`: {err}", self.path.display());
            storage_error("unlock file", err).context(diagnostic)
        })
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        if let Some(file) = self.file.take() {
            let _ = FileExt::unlock(&file);
        }
    }
}

pub(crate) fn try_lock_file(
    path: &Path,
    lock: impl FnOnce(&File) -> Result<(), TryLockError>,
) -> TalosResult<Option<FileLock>> {
    create_parent_dir(path)?;
    let file = open_lock_file(path)?;
    match lock(&file) {
        Ok(()) => Ok(Some(FileLock {
            path: path.to_path_buf(),
            file: Some(file),
        })),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(err)) => Err({
            let diagnostic = format!("try lock file `{}`: {err}", path.display());
            storage_error("try lock file", err).context(diagnostic)
        }),
    }
}
