//! Desktop admission and binary media over the Gateway's authenticated origin.

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use reqwest::header;
use talos_error::{ErrorCode, TalosError, TalosResult};
use tokio_tungstenite::{
    tungstenite::{
        handshake::{client::generate_key, derive_accept_key},
        protocol::{Role, WebSocketConfig},
        Message,
    },
    WebSocketStream,
};

use super::{request::http_error, AppServerClient, APP_SERVER_REQUEST_TIMEOUT};

const FRAME_LIMIT: usize = 64 * 1024;

/// A desktop media connection. Drop or close the stream to release its viewer.
pub struct DesktopStream(
    WebSocketStream<reqwest::Upgraded>,
    super::routes::StreamFence,
);

impl AppServerClient {
    /// Exchange a single-use view grant for a bidirectional binary media stream.
    pub async fn connect_desktop(
        &self,
        grant: &crate::DesktopViewGrant,
    ) -> TalosResult<DesktopStream> {
        self.exchange_desktop_ticket(&grant.ticket, &grant.stream_id, Some(&grant.generation))
            .await
    }

    /// Open the viewer and send the admission frame before returning the binary stream.
    pub async fn connect_desktop_ticket(
        &self,
        ticket: &str,
        stream_id: &str,
    ) -> TalosResult<DesktopStream> {
        self.exchange_desktop_ticket(ticket, stream_id, None).await
    }

    async fn exchange_desktop_ticket(
        &self,
        ticket: &str,
        stream_id: &str,
        generation: Option<&str>,
    ) -> TalosResult<DesktopStream> {
        let http = self.remote_http()?;
        http.require_user_auth()?;
        let invalid = || TalosError::new(ErrorCode::InvalidRequest, "Invalid desktop admission.");
        if ticket.is_empty() || stream_id.is_empty() || ticket.len() > 8192 {
            return Err(invalid());
        }
        let mut url = http.origin.join("v1/desktop/stream").map_err(http_error)?;
        url.query_pairs_mut().append_pair("streamId", stream_id);
        let key = generate_key();
        let (response, admission, mut fence) = if let Some(routes) = &http.routes {
            routes
                .upgrade(&url, &key, ticket, stream_id, generation)
                .await?
        } else {
            let admission = serde_json::json!({
                "ticket": ticket, "accessToken": http.access_token,
            })
            .to_string();
            if admission.len() > 8192 {
                return Err(invalid());
            }
            let response = http
                .client
                .get(url)
                .version(reqwest::Version::HTTP_11)
                .header(header::ORIGIN, http.origin.origin().ascii_serialization())
                .header(header::CONNECTION, "Upgrade")
                .header(header::UPGRADE, "websocket")
                .header(header::SEC_WEBSOCKET_VERSION, "13")
                .header(header::SEC_WEBSOCKET_KEY, &key)
                .timeout(APP_SERVER_REQUEST_TIMEOUT)
                .send()
                .await
                .map_err(http_error)?;
            (response, admission, Default::default())
        };
        let headers = response.headers();
        if response.status() != reqwest::StatusCode::SWITCHING_PROTOCOLS
            || !headers
                .get(header::UPGRADE)
                .is_some_and(|h| h.as_bytes().eq_ignore_ascii_case(b"websocket"))
            || !headers
                .get(header::CONNECTION)
                .is_some_and(|h| h.as_bytes().eq_ignore_ascii_case(b"upgrade"))
            || headers
                .get(header::SEC_WEBSOCKET_ACCEPT)
                .is_none_or(|h| h != derive_accept_key(key.as_bytes()).as_str())
        {
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Desktop upgrade failed.",
            ));
        }
        let config = WebSocketConfig::default()
            .max_message_size(Some(FRAME_LIMIT))
            .max_frame_size(Some(FRAME_LIMIT));
        let mut socket = WebSocketStream::from_raw_socket(
            fence.guard(response.upgrade()).await?.map_err(http_error)?,
            Role::Client,
            Some(config),
        )
        .await;
        fence
            .guard(socket.send(Message::Text(admission.into())))
            .await?
            .map_err(http_error)?;
        fence.admitted();
        Ok(DesktopStream(socket, fence))
    }
}

impl DesktopStream {
    /// Split media into frames supported by the Gateway.
    pub async fn send(&mut self, mut data: Bytes) -> TalosResult<()> {
        while !data.is_empty() {
            let chunk = data.split_to(data.len().min(FRAME_LIMIT));
            self.1
                .guard(self.0.send(Message::Binary(chunk)))
                .await?
                .map_err(http_error)?;
        }
        Ok(())
    }

    /// Receive one media frame, or None when the viewer closes.
    pub async fn recv(&mut self) -> TalosResult<Option<Bytes>> {
        while let Some(frame) = self.1.guard(self.0.next()).await? {
            match frame.map_err(http_error)? {
                Message::Binary(data) if !data.is_empty() => return Ok(Some(data)),
                Message::Close(_) => break,
                Message::Ping(_) | Message::Pong(_) => continue,
                _ => {
                    return Err(TalosError::new(
                        ErrorCode::InvalidRequest,
                        "Expected binary desktop media.",
                    ))
                }
            }
        }
        Ok(None)
    }

    pub async fn close(mut self) -> TalosResult<()> {
        self.0.close(None).await.map_err(http_error)
    }
}
