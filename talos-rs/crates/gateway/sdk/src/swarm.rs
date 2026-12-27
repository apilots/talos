//! One request on the launching host's private role channel. No profile discovery.
use std::{env, path::PathBuf};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::swarm::{BoardPage, BoardRequest, ROLE_SOCKET_ENV};

/// Routing hint only. The host authenticates the peer, never the socket path.
pub fn in_swarm_role() -> bool {
    env::var_os(ROLE_SOCKET_ENV).is_some()
}

/// Single-use client configured exclusively by the role launcher.
pub struct SwarmBoardClient {
    socket: PathBuf,
}

impl SwarmBoardClient {
    pub fn from_env() -> TalosResult<Self> {
        Self::from_lookup(|name| env::var_os(name))
    }

    fn from_lookup(lookup: impl Fn(&str) -> Option<std::ffi::OsString>) -> TalosResult<Self> {
        let socket = lookup(ROLE_SOCKET_ENV)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .filter(|_| {
                lookup("TALOS_SYSTEM_TOKEN").is_none() && lookup("TALOS_GATEWAY_URL").is_none()
            })
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::PermissionDenied,
                    "Use only the private Swarm role channel.",
                )
            })?;
        Ok(Self { socket })
    }

    pub async fn request(self, request: BoardRequest) -> TalosResult<BoardPage> {
        let socket = self.socket;
        #[cfg(unix)]
        {
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                let mut stream = tokio::net::UnixStream::connect(socket)
                    .await
                    .map_err(channel_error)?;
                exchange(&mut stream, request).await
            })
            .await
            .map_err(|error| {
                TalosError::from_source(
                    ErrorCode::Timeout,
                    "The Swarm host did not respond in time.",
                    error,
                )
            })?
        }
        #[cfg(not(unix))]
        {
            let _ = (socket, request);
            Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Swarm role channels are unavailable on this platform.",
            ))
        }
    }
}

#[cfg(unix)]
fn channel_error(error: std::io::Error) -> TalosError {
    TalosError::from_source(
        ErrorCode::ServiceUnavailable,
        "The Swarm host is unavailable.",
        error,
    )
}

#[cfg(unix)]
async fn exchange(
    stream: &mut tokio::net::UnixStream,
    request: BoardRequest,
) -> TalosResult<BoardPage> {
    use futures_util::{SinkExt, StreamExt};
    use talos_types::swarm::{BoardReply, MAX_FRAME_BYTES};
    use tokio_util::codec::LengthDelimitedCodec;

    let frame = serde_json::to_vec(&request).map_err(|error| {
        TalosError::internal_with_source("Could not encode board request.", error)
    })?;
    if frame.len() > MAX_FRAME_BYTES {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Board request exceeds the size limit.",
        ));
    }
    let mut stream = LengthDelimitedCodec::builder()
        .max_frame_length(MAX_FRAME_BYTES)
        .new_framed(stream);
    stream.send(frame.into()).await.map_err(channel_error)?;
    let reply = stream
        .next()
        .await
        .ok_or_else(|| channel_error(std::io::ErrorKind::UnexpectedEof.into()))?
        .map_err(channel_error)?;
    match serde_json::from_slice(&reply).map_err(|error| {
        TalosError::from_source(
            ErrorCode::ServiceUnavailable,
            "Invalid board response.",
            error,
        )
    })? {
        BoardReply::Success(page) => Ok(page),
        BoardReply::Error(error) => Err(error.into()),
    }
}

#[cfg(all(test, unix))]
#[path = "swarm_tests.rs"]
mod tests;
