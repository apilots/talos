use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use talos_types::swarm::{BoardReply, BoardRequest};
use tokio::process::Child;

/// A private role endpoint. The path is only a locator, never an authorization.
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
    use tokio::net::{UnixListener, UnixStream};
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

        /// Keep the child unreaped until its private request has completed.
        pub async fn serve_once<F: Future<Output = BoardReply>>(
            self,
            child: &Child,
            handler: impl FnOnce(BoardRequest) -> F,
        ) -> io::Result<()> {
            let pid = child.id().ok_or(io::ErrorKind::PermissionDenied)?;
            tokio::time::timeout(Duration::from_secs(10), async {
                let (stream, _) = self.listener.accept().await?;
                drop(self);
                if peer_pid(&stream)? != pid {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                exchange(stream, handler).await
            })
            .await
            .map_err(|_| io::ErrorKind::TimedOut)?
        }

        /// One sandboxed, non-pooled adapter per Turn. Pi starts Bash in its own
        /// process group, so verify the OS process tree rather than a group ID.
        #[cfg(target_os = "macos")]
        pub async fn serve_adapter(
            self,
            child: &Child,
            cli: &Path,
            turn: &talos_service::swarm::SwarmTurn,
        ) -> io::Result<()> {
            let root = child.id().ok_or(io::ErrorKind::PermissionDenied)?;
            let cli = cli.canonicalize()?;
            loop {
                let (stream, _) = self.listener.accept().await?;
                let pid = peer_pid(&stream)?;
                if !is_role_cli(pid, root, &cli) {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                tokio::time::timeout(
                    Duration::from_secs(10),
                    exchange(stream, |request| turn.handle(request)),
                )
                .await
                .map_err(|_| io::ErrorKind::TimedOut)??;
            }
        }
    }

    fn peer_pid(stream: &UnixStream) -> io::Result<u32> {
        let peer = stream.peer_cred()?;
        peer.pid()
            .and_then(|id| u32::try_from(id).ok())
            .filter(|_| peer.uid() == geteuid().as_raw())
            .ok_or_else(|| io::ErrorKind::PermissionDenied.into())
    }

    #[cfg(target_os = "macos")]
    pub(super) fn is_role_cli(peer: u32, root: u32, cli: &Path) -> bool {
        use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
        let mut system = System::new();
        let mut pid = Pid::from_u32(peer);
        for depth in 0..8 {
            let mut refresh = ProcessRefreshKind::nothing();
            if depth == 0 {
                refresh = refresh.with_exe(UpdateKind::Always);
            }
            system.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, refresh);
            let Some(process) = system.process(pid) else {
                return false;
            };
            if depth == 0
                && process
                    .exe()
                    .and_then(|path| path.canonicalize().ok())
                    .as_deref()
                    != Some(cli)
            {
                return false;
            }
            let Some(parent) = process.parent() else {
                return false;
            };
            if parent.as_u32() == root {
                return true;
            }
            if parent.as_u32() <= 1 || parent == pid {
                return false;
            }
            pid = parent;
        }
        false
    }

    async fn exchange<F: Future<Output = BoardReply>>(
        stream: UnixStream,
        handler: impl FnOnce(BoardRequest) -> F,
    ) -> io::Result<()> {
        let mut stream = LengthDelimitedCodec::builder()
            .max_frame_length(MAX_FRAME_BYTES)
            .new_framed(stream);
        let frame = stream.next().await.ok_or(io::ErrorKind::UnexpectedEof)??;
        let request = serde_json::from_slice(&frame).map_err(|_| io::ErrorKind::InvalidData)?;
        let reply =
            serde_json::to_vec(&handler(request).await).map_err(|_| io::ErrorKind::InvalidData)?;
        stream.send(reply.into()).await
    }
}

#[cfg(not(unix))]
impl SwarmRoleSocket {
    pub fn bind() -> io::Result<Self> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub async fn serve_once<F: Future<Output = BoardReply>>(
        self,
        _child: &Child,
        _handler: impl FnOnce(BoardRequest) -> F,
    ) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
#[path = "swarm_role_tests.rs"]
mod tests;
