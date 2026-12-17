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
        let mut writer = self.try_clone_file()?;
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

    /// Duplicate the open file description for a child process. On Unix this
    /// keeps the advisory lock alive if the parent dies without unlocking it.
    /// Normal guard drop still unlocks all duplicates.
    pub fn try_clone_file(&self) -> TalosResult<File> {
        self.file
            .as_ref()
            .expect("unlock consumes the guard")
            .try_clone()
            .map_err(|err| {
                let diagnostic = format!("clone lock file `{}`: {err}", self.path.display());
                storage_error("clone lock file", err).context(diagnostic)
            })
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
