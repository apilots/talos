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
pub struct DesktopStream(WebSocketStream<reqwest::Upgraded>);

impl AppServerClient {
    /// Exchange a single-use view grant for a bidirectional binary media stream.
    pub async fn connect_desktop(
        &self,
        grant: &crate::DesktopViewGrant,
    ) -> TalosResult<DesktopStream> {
        let http = self.remote_http()?;
        http.require_user_auth()?;
        let admission = serde_json::json!({
            "ticket": grant.ticket,
            "accessToken": http.access_token,
        })
        .to_string();
        if grant.ticket.is_empty() || grant.stream_id.is_empty() || admission.len() > 8192 {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Invalid desktop admission.",
            ));
        }

        // Reuse the validated origin and trusted CA. Secrets belong only in the first frame.
        let key = generate_key();
        let response = http
            .client
            .get(http.origin.join("v1/desktop/stream").map_err(http_error)?)
            .query(&[("streamId", &grant.stream_id)])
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
            response.upgrade().await.map_err(http_error)?,
            Role::Client,
            Some(config),
        )
        .await;
        socket
            .send(Message::Text(admission.into()))
            .await
            .map_err(http_error)?;
        Ok(DesktopStream(socket))
    }
}

impl DesktopStream {
    /// Split media into frames supported by the Gateway.
    pub async fn send(&mut self, mut data: Bytes) -> TalosResult<()> {
        while !data.is_empty() {
            let chunk = data.split_to(data.len().min(FRAME_LIMIT));
            self.0
                .send(Message::Binary(chunk))
                .await
                .map_err(http_error)?;
        }
        Ok(())
    }

    /// Receive one media frame, or None when the viewer closes.
    pub async fn recv(&mut self) -> TalosResult<Option<Bytes>> {
        while let Some(frame) = self.0.next().await {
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
