//! Read-only directory capabilities. Path resolution is delegated to cap-std.
use cap_std::fs::{Dir, OpenOptions};
use std::{
    io::{Read, Seek, SeekFrom},
    ops::Range,
    path::{Component, Path, PathBuf},
};
use talos_error::{ErrorCode, TalosError, TalosResult};

pub struct RootedDirectory {
    directory: Dir,
    original_root: PathBuf,
    canonical_root: PathBuf,
}

#[derive(Debug)]
pub struct FileRangeRead {
    pub path: PathBuf,
    pub size_bytes: u64,
    pub prefix: Vec<u8>,
    pub bytes: Vec<u8>,
}

impl RootedDirectory {
    /// The caller owns authorization of this root. Keep this object alive for
    /// the grant lifetime; replacing the original path cannot rebind the grant.
    pub fn open(root: &Path) -> TalosResult<Self> {
        let canonical_root = std::fs::canonicalize(root).map_err(read_error)?;
        let directory = Dir::open_ambient_dir(&canonical_root, cap_std::ambient_authority())
            .map_err(read_error)?;
        Ok(Self {
            directory,
            original_root: root.to_owned(),
            canonical_root,
        })
    }

    fn relative_path<'a>(&self, path: &'a Path) -> TalosResult<&'a Path> {
        if path.is_absolute() {
            path.strip_prefix(&self.canonical_root)
                .or_else(|_| path.strip_prefix(&self.original_root))
                .map_err(|_| TalosError::authorization_denied())
        } else {
            Ok(path)
        }
    }

    /// Locate an entry in this resource origin without extending the directory capability.
    pub fn resource_path(&self, path: &Path) -> TalosResult<PathBuf> {
        let relative = self.relative_path(path)?;
        let resolved = self.directory.canonicalize(relative).map_err(read_error)?;
        if relative
            .components()
            .any(|component| component == Component::ParentDir)
        {
            Ok(resolved)
        } else {
            Ok(relative.components().collect())
        }
    }

    /// Resolve paths beneath the pinned directory, including relative symlinks.
    pub fn read(&self, path: &Path, range: Range<u64>) -> TalosResult<FileRangeRead> {
        let path = self.relative_path(path)?;
        require_regular(self.directory.metadata(path).map_err(read_error)?.is_file())?;
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use cap_std::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NONBLOCK);
        }
        let mut file = self
            .directory
            .open_with(path, &options)
            .map_err(read_error)?;
        read_file(&mut file, path, range)
    }
}

/// A pinned file opened under the current OS identity for a direct file read.
pub struct PreviewFile {
    path: PathBuf,
    file: cap_std::fs::File,
}

impl PreviewFile {
    pub fn open(path: &Path) -> TalosResult<Self> {
        require_regular(std::fs::metadata(path).map_err(read_error)?.is_file())?;
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        // A replacement FIFO must not block the execution host while opening it.
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NONBLOCK);
        }
        let file = options.open(path).map_err(read_error)?;
        require_regular(file.metadata().map_err(read_error)?.is_file())?;
        Ok(Self {
            path: path.to_path_buf(),
            file: cap_std::fs::File::from_std(file),
        })
    }

    pub fn read(&mut self, range: Range<u64>) -> TalosResult<FileRangeRead> {
        read_file(&mut self.file, &self.path, range)
    }
}

fn require_regular(is_file: bool) -> TalosResult<()> {
    if is_file {
        Ok(())
    } else {
        Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "The preview resource must be a regular file.",
        ))
    }
}

fn read_file(
    file: &mut cap_std::fs::File,
    path: &Path,
    range: Range<u64>,
) -> TalosResult<FileRangeRead> {
    let metadata = file.metadata().map_err(read_error)?;
    require_regular(metadata.is_file())?;
    file.seek(SeekFrom::Start(0)).map_err(read_error)?;
    let mut prefix = Vec::new();
    (&mut *file)
        .take(64 * 1024)
        .read_to_end(&mut prefix)
        .map_err(read_error)?;
    file.seek(SeekFrom::Start(range.start))
        .map_err(read_error)?;
    let mut bytes = Vec::new();
    file.take(range.end.saturating_sub(range.start))
        .read_to_end(&mut bytes)
        .map_err(read_error)?;
    Ok(FileRangeRead {
        path: path.to_path_buf(),
        size_bytes: metadata.len(),
        prefix,
        bytes,
    })
}

fn read_error(error: std::io::Error) -> TalosError {
    match error.kind() {
        std::io::ErrorKind::NotFound => TalosError::new(
            ErrorCode::ResourceNotFound,
            "The preview file no longer exists.",
        ),
        std::io::ErrorKind::PermissionDenied => TalosError::authorization_denied(),
        _ => TalosError::internal_with_source(
            "Read the preview resource; technical details were withheld.",
            error,
        ),
    }
}
