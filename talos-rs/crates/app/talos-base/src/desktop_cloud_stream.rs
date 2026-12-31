//! Redeem a personal Talo grant at the Server that issued it.
use super::*;
use agent_protocol::DesktopTransport;
use futures_util::{SinkExt, StreamExt};
use reqwest_websocket::{Message, RequestBuilderExt, WebSocket};
use serde_json::json;
use tokio::sync::mpsc;

impl DesktopCloud {
    // A media exchange must use the SDK session that issued its ticket.
    // Expose only a short-lived local handle to IPC, never the remote secret.
    pub(super) async fn retain_viewer(
        &self,
        actor: &Actor,
        selection: Selection,
        grant: &mut talos_types::DesktopViewGrant,
    ) -> TalosResult<()> {
        let token = actor
            .access_token
            .as_deref()
            .ok_or_else(TalosError::authorization_denied)?;
        let now = chrono::Utc::now().timestamp();
        let mut viewers = self.viewers.lock().await;
        viewers.retain(|_, v| v.expires > now);
        let cancelled = selection.cancellation();
        if cancelled.is_cancelled()
            || viewers.len() >= 128
            || grant.ticket.is_empty()
            || grant.expires_at <= now
        {
            return Err(TalosError::authorization_denied());
        }
        let handle = uuid::Uuid::new_v4().to_string();
        let expires = grant.expires_at.min(now + 60);
        viewers.insert(
            handle.clone(),
            PendingViewer {
                selection,
                stream: grant.stream_id.clone(),
                ticket: std::mem::replace(&mut grant.ticket, format!("scoped:{handle}")),
                user: actor.user_id.clone(),
                token_digest: ring::digest::digest(&ring::digest::SHA256, token.as_bytes()),
                expires,
            },
        );
        let weak = std::sync::Arc::downgrade(&self.viewers);
        tokio::spawn(async move {
            tokio::select! {
                _ = cancelled.cancelled() => (),
                _ = tokio::time::sleep(Duration::from_secs((expires - now) as u64)) => (),
            }
            if let Some(viewers) = weak.upgrade() {
                viewers.lock().await.remove(&handle);
            }
        });
        Ok(())
    }

    pub(crate) async fn connect_viewer(
        &self,
        actor: &Actor,
        ticket: &str,
        stream_id: &str,
    ) -> TalosResult<DesktopTransport> {
        let token = actor
            .access_token
            .as_deref()
            .ok_or_else(TalosError::authorization_denied)?;
        let mut pinned = None;
        let mut socket = if let Some(handle) = ticket.strip_prefix("scoped:") {
            let mut viewers = self.viewers.lock().await;
            let valid = viewers.get(handle).is_some_and(|pending| {
                pending.user == actor.user_id
                    && pending.stream == stream_id
                    && pending.expires > chrono::Utc::now().timestamp()
                    && pending.token_digest.as_ref()
                        == ring::digest::digest(&ring::digest::SHA256, token.as_bytes()).as_ref()
            });
            if !valid {
                return Err(TalosError::authorization_denied());
            }
            let pending = viewers
                .remove(handle)
                .ok_or_else(TalosError::authorization_denied)?;
            drop(viewers);
            let current = self.select(actor, &pending.selection.computer).await?;
            if !pending.selection.same_owner(&current) {
                return Err(TalosError::authorization_denied());
            }
            pinned = Some(current);
            MediaSocket::Scoped(
                pending
                    .selection
                    .client
                    .connect_desktop_ticket(&pending.ticket, stream_id)
                    .await?,
            )
        } else {
            if std::env::var_os(crate::connections_client::PROFILE_ENV).is_some() {
                return Err(TalosError::authorization_denied());
            }
            let mut url = self
                .origin
                .join("/v1/desktop/stream")
                .map_err(|_| invalid_origin())?;
            url.query_pairs_mut().append_pair("streamId", stream_id);
            let mut socket = self
                .client
                .get(url)
                .timeout(std::time::Duration::from_secs(60))
                .version(reqwest::Version::HTTP_11)
                .header(
                    reqwest::header::ORIGIN,
                    self.origin.origin().ascii_serialization(),
                )
                .upgrade()
                .send()
                .await
                .map_err(media_error)?
                .into_websocket()
                .await
                .map_err(media_error)?;
            socket
                .send(Message::Text(
                    json!({"ticket": ticket, "accessToken": token}).to_string(),
                ))
                .await
                .map_err(media_error)?;
            MediaSocket::Legacy(socket)
        };
        // The Server validates the ticket after upgrade and RFB speaks first.
        let first = tokio::time::timeout(Duration::from_secs(5), next_media_frame(&mut socket))
            .await
            .map_err(|error| {
                TalosError::from_source(
                    ErrorCode::Timeout,
                    "The Computer Server did not start the desktop stream in time.",
                    error,
                )
            })??
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::ServiceUnavailable,
                    "The Computer Server closed the desktop stream before sending media.",
                )
            })?;
        let (outgoing, mut input) = mpsc::channel::<Vec<u8>>(64);
        let (output, incoming) = mpsc::channel(64);
        let stopped = pinned
            .as_ref()
            .map(|owner| owner.cancellation().child_token())
            .unwrap_or_default();
        let stop = stopped.clone();
        tokio::spawn(async move {
            let _pinned = pinned;
            if output.send(Ok(first)).await.is_err() {
                return;
            }
            let pump = async {
                loop {
                    tokio::select! {
                        frame = input.recv() => {
                            let Some(frame) = frame else { break };
                            socket.send_frame(frame).await?;
                        }
                        frame = next_media_frame(&mut socket) => {
                            let Some(data) = frame? else { break; };
                            if output.send(Ok(data)).await.is_err() { break; }
                        }
                    }
                }
                Ok(())
            };
            tokio::select! {
                _ = stop.cancelled() => (),
                result = pump => if let Err(error) = result { let _ = output.send(Err(error)).await; },
            }
        });
        Ok(DesktopTransport {
            incoming,
            outgoing,
            stopped,
        })
    }
}

enum MediaSocket {
    Legacy(WebSocket),
    Scoped(talos_sdk::DesktopStream),
}
impl MediaSocket {
    async fn send_frame(&mut self, frame: Vec<u8>) -> TalosResult<()> {
        match self {
            Self::Legacy(socket) => socket
                .send(Message::Binary(frame.into()))
                .await
                .map_err(media_error),
            Self::Scoped(socket) => socket.send(frame.into()).await,
        }
    }
}
async fn next_media_frame(socket: &mut MediaSocket) -> TalosResult<Option<Vec<u8>>> {
    let socket = match socket {
        MediaSocket::Scoped(socket) => {
            return socket.recv().await.map(|v| v.map(|data| data.to_vec()))
        }
        MediaSocket::Legacy(socket) => socket,
    };
    loop {
        match socket.next().await.transpose().map_err(media_error)? {
            Some(Message::Binary(data)) if !data.is_empty() && data.len() <= 64 * 1024 => {
                return Ok(Some(data.to_vec()));
            }
            Some(Message::Close { .. }) | None => return Ok(None),
            Some(Message::Ping(_) | Message::Pong(_)) => (),
            _ => {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Invalid desktop media frame.",
                ))
            }
        }
    }
}

fn media_error(error: reqwest_websocket::Error) -> TalosError {
    TalosError::from_source(
        ErrorCode::ServiceUnavailable,
        "The Computer Server desktop stream is unavailable.",
        error,
    )
}
