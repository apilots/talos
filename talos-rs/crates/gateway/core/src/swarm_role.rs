use std::io;
use std::path::{Path, PathBuf};
use talos_types::swarm::{BoardReply, BoardRequest};
use tokio::process::Child;

/// A single role invocation. The path is only a locator, never an authorization.
pub struct SwarmRoleSocket {
    path: PathBuf,
    #[cfg(unix)]
    listener: tokio::net::UnixListener,
    #[cfg(unix)]
    _directory: tempfile::TempDir,
}

impl SwarmRoleSocket {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(unix)]
mod local {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use rustix::process::geteuid;
    use std::fs::{self, Permissions};
    use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
    use std::time::Duration;
    use talos_types::swarm::MAX_FRAME_BYTES;
    use tokio::net::UnixListener;
    use tokio_util::codec::LengthDelimitedCodec;

    impl SwarmRoleSocket {
        pub fn bind() -> io::Result<Self> {
            // Keep sun_path short even on macOS and ignore caller-supplied TMPDIR.
            let directory = tempfile::Builder::new()
                .prefix(".talos-")
                .permissions(Permissions::from_mode(0o700))
                .tempdir_in("/tmp")?;
            let metadata = fs::symlink_metadata(directory.path())?;
            let uid = geteuid().as_raw();
            if !metadata.is_dir() || metadata.uid() != uid || metadata.mode() & 0o777 != 0o700 {
                return Err(io::ErrorKind::PermissionDenied.into());
            }

            let path = directory.path().join("role");
            let listener = UnixListener::bind(&path)?;
            fs::set_permissions(&path, Permissions::from_mode(0o600))?;
            let metadata = fs::symlink_metadata(&path)?;
            if !metadata.file_type().is_socket()
                || metadata.uid() != uid
                || metadata.mode() & 0o777 != 0o600
            {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            Ok(Self {
                path,
                listener,
                _directory: directory,
            })
        }

        /// Borrow the directly spawned CLI until the exchange finishes so the host
        /// cannot reap it and accidentally authorize a recycled PID. The host must
        /// revalidate the live role at commit in its synchronous handler.
        pub async fn serve_once(
            self,
            child: &Child,
            handler: impl FnOnce(BoardRequest) -> BoardReply,
        ) -> io::Result<()> {
            let pid = child.id().ok_or(io::ErrorKind::PermissionDenied)?;
            tokio::time::timeout(Duration::from_secs(10), self.exchange(pid, handler))
                .await
                .map_err(|_| io::ErrorKind::TimedOut)?
        }

        async fn exchange(
            self,
            pid: u32,
            handler: impl FnOnce(BoardRequest) -> BoardReply,
        ) -> io::Result<()> {
            let (stream, _) = self.listener.accept().await?;
            drop(self);
            let credentials = stream.peer_cred()?;
            if credentials.uid() != geteuid().as_raw()
                || credentials.pid().and_then(|id| u32::try_from(id).ok()) != Some(pid)
            {
                return Err(io::ErrorKind::PermissionDenied.into());
            }

            let mut stream = LengthDelimitedCodec::builder()
                .max_frame_length(MAX_FRAME_BYTES)
                .new_framed(stream);
            let frame = stream.next().await.ok_or(io::ErrorKind::UnexpectedEof)??;
            let request = serde_json::from_slice(&frame).map_err(|_| io::ErrorKind::InvalidData)?;
            let reply =
                serde_json::to_vec(&handler(request)).map_err(|_| io::ErrorKind::InvalidData)?;
            stream.send(reply.into()).await
        }
    }
}

#[cfg(not(unix))]
impl SwarmRoleSocket {
    pub fn bind() -> io::Result<Self> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub async fn serve_once(
        self,
        _child: &Child,
        _handler: impl FnOnce(BoardRequest) -> BoardReply,
    ) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
#[path = "swarm_role_tests.rs"]
mod tests;
