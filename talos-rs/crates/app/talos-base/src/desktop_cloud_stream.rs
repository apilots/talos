//! Redeem a personal Talo grant at the Server that issued it.
use super::*;
use agent_protocol::DesktopTransport;
use axum::{
    extract::{
        ws::{Message as AxumMessage, WebSocketUpgrade},
        Query, State,
    },
    http::{HeaderMap, StatusCode, Uri},
    response::Response,
};
use futures_util::{SinkExt, StreamExt};
use reqwest_websocket::{Message, RequestBuilderExt, WebSocket};
use serde_json::json;
use std::sync::Arc;
use subtle::ConstantTimeEq;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const MAX_DESKTOP_FRAME_BYTES: usize = 64 * 1024;
const MAX_TICKET_MESSAGE_BYTES: usize = 8192;

impl DesktopCloud {
    // A media exchange must use the SDK session that issued its ticket.
    // Expose only a short-lived local handle bound to its consumer, never the remote secret.
    pub(super) async fn retain_viewer(
        &self,
        actor: &Actor,
        target: PendingTarget,
        grant: &mut talos_types::DesktopViewGrant,
    ) -> TalosResult<()> {
        let token = actor
            .access_token
            .as_deref()
            .filter(|token| !token.trim().is_empty())
            .ok_or_else(TalosError::authorization_denied)?;
        let now = chrono::Utc::now().timestamp();
        let mut viewers = self.viewers.lock().await;
        viewers.retain(|_, v| v.expires > now);
        let cancelled = match &target {
            PendingTarget::Scoped(selection) => Some(selection.cancellation()),
            PendingTarget::Legacy { .. } => None,
        };
        if cancelled
            .as_ref()
            .is_some_and(CancellationToken::is_cancelled)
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
                consumer: self.consumer,
                target,
                stream: grant.stream_id.clone(),
                ticket: std::mem::replace(&mut grant.ticket, format!("{SCOPED_TICKET}{handle}")),
                user: actor.user_id.clone(),
                token_digest: ring::digest::digest(&ring::digest::SHA256, token.as_bytes()),
                expires,
            },
        );
        let weak = std::sync::Arc::downgrade(&self.viewers);
        tokio::spawn(async move {
            let sleep = tokio::time::sleep(Duration::from_secs((expires - now) as u64));
            if let Some(cancelled) = cancelled {
                tokio::select! {
                    _ = cancelled.cancelled() => (),
                    _ = sleep => (),
                }
            } else {
                sleep.await;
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
        self.connect_viewer_for(self.consumer, actor, ticket, stream_id)
            .await
    }

    pub(super) async fn connect_viewer_for(
        &self,
        consumer: ViewerConsumer,
        actor: &Actor,
        ticket: &str,
        stream_id: &str,
    ) -> TalosResult<DesktopTransport> {
        if self.consumer != consumer {
            return Err(TalosError::authorization_denied());
        }
        let token = actor
            .access_token
            .as_deref()
            .filter(|token| !token.trim().is_empty())
            .ok_or_else(TalosError::authorization_denied)?;
        let token_digest = ring::digest::digest(&ring::digest::SHA256, token.as_bytes());
        let mut pinned = None;
        let mut socket = if let Some(handle) = ticket.strip_prefix(SCOPED_TICKET) {
            let mut viewers = self.viewers.lock().await;
            let valid = viewers.get(handle).is_some_and(|pending| {
                pending.consumer == consumer
                    && pending.user == actor.user_id
                    && pending.stream == stream_id
                    && pending.expires > chrono::Utc::now().timestamp()
                    && bool::from(pending.token_digest.as_ref().ct_eq(token_digest.as_ref()))
            });
            if !valid {
                return Err(TalosError::authorization_denied());
            }
            let pending = viewers
                .remove(handle)
                .ok_or_else(TalosError::authorization_denied)?;
            drop(viewers);
            match pending.target {
                PendingTarget::Scoped(selection) => {
                    let selection = *selection;
                    let current = self.select(actor, &selection.computer).await?;
                    if !selection.same_owner(&current) {
                        return Err(TalosError::authorization_denied());
                    }
                    pinned = Some(current);
                    MediaSocket::Scoped(
                        selection
                            .client
                            .connect_desktop_ticket(&pending.ticket, stream_id)
                            .await?,
                    )
                }
                PendingTarget::Legacy { fence } => {
                    if self.uses_routes() {
                        return Err(TalosError::authorization_denied());
                    }
                    if let Some(expected_fence) = fence {
                        let current_fence = self.legacy_request_fence(actor)?;
                        if current_fence != Some(expected_fence) {
                            return Err(TalosError::authorization_denied());
                        }
                    }
                    self.connect_legacy_socket(&pending.ticket, token, stream_id)
                        .await?
                }
            }
        } else {
            if self.uses_routes() || consumer != ViewerConsumer::DesktopIpc {
                return Err(TalosError::authorization_denied());
            }
            self.connect_legacy_socket(ticket, token, stream_id).await?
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

    async fn connect_legacy_socket(
        &self,
        ticket: &str,
        token: &str,
        stream_id: &str,
    ) -> TalosResult<MediaSocket> {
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
        Ok(MediaSocket::Legacy(socket))
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PersonalStreamQuery {
    stream_id: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PersonalStreamTicket {
    ticket: String,
    #[serde(rename = "accessToken")]
    access_token: Option<String>,
}

/// Redeem personal HTTP desktop tickets (both local grants and scoped remote handles)
/// on the personal local Gateway listener without exposing raw upstream credentials.
pub(crate) async fn personal_desktop_stream_handler(
    State(router): State<Arc<PersonalComputerRouter>>,
    Query(query): Query<PersonalStreamQuery>,
    headers: HeaderMap,
    uri: Uri,
    ws: WebSocketUpgrade,
) -> Result<Response, StatusCode> {
    if !same_origin(&headers) {
        return Err(StatusCode::FORBIDDEN);
    }
    let Some(stream_id) = query
        .stream_id
        .filter(|id| !id.is_empty() && id.len() <= 128)
    else {
        return Err(StatusCode::BAD_REQUEST);
    };
    if uri
        .query()
        .is_none_or(|q| !q.starts_with("streamId=") || q.contains('&'))
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    Ok(ws
        .max_message_size(MAX_DESKTOP_FRAME_BYTES)
        .max_frame_size(MAX_DESKTOP_FRAME_BYTES)
        .write_buffer_size(32 * 1024)
        .max_write_buffer_size(128 * 1024)
        .on_upgrade(move |mut socket| async move {
            if let Err(error) = serve_personal_stream(&router, &stream_id, &mut socket).await {
                talos_logging::report_error(&error);
            }
            let _ = tokio::time::timeout(Duration::from_millis(250), socket.close()).await;
        }))
}

async fn serve_personal_stream(
    router: &PersonalComputerRouter,
    stream_id: &str,
    socket: &mut axum::extract::ws::WebSocket,
) -> TalosResult<()> {
    let message = tokio::time::timeout(Duration::from_secs(5), socket.recv())
        .await
        .map_err(|_| stream_denied())?
        .ok_or_else(stream_denied)?
        .map_err(|_| stream_denied())?;
    let AxumMessage::Text(text) = message else {
        return Err(stream_denied());
    };
    if text.len() > MAX_TICKET_MESSAGE_BYTES {
        return Err(stream_denied());
    }
    let admission: PersonalStreamTicket =
        serde_json::from_str(&text).map_err(|_| stream_denied())?;
    let token = admission
        .access_token
        .as_deref()
        .filter(|token| !token.is_empty())
        .ok_or_else(stream_denied)?;
    let host = router.host();
    let identity = attached_personal_user(host, token).await?;
    let actor = Actor::regular(identity.user_id)
        .with_username(identity.username)
        .with_role(identity.role)
        .with_user_type(identity.user_type)
        .with_access_token(token);
    let mut media = if admission.ticket.starts_with(SCOPED_TICKET) {
        router
            .connect_viewer(&actor, &admission.ticket, stream_id)
            .await?
    } else if admission.ticket.starts_with(SERVER_TICKET) {
        return Err(stream_denied());
    } else {
        host.gateway
            .consume_desktop_ticket(&actor, admission.ticket, Some(stream_id))
            .await?
    };
    let drain = host.drain_started.clone();
    let result = async {
        loop {
            tokio::select! {
                biased;
                _ = drain.cancelled() => break,
                _ = media.stopped.cancelled() => break,
                incoming = socket.recv() => {
                    let Some(incoming) = incoming else { break };
                    match incoming.map_err(|_| stream_denied())? {
                        AxumMessage::Binary(bytes)
                            if !bytes.is_empty() && bytes.len() <= MAX_DESKTOP_FRAME_BYTES =>
                        {
                            tokio::time::timeout(Duration::from_secs(2), media.outgoing.send(bytes))
                                .await
                                .map_err(|_| stream_denied())?
                                .map_err(|_| stream_denied())?;
                        }
                        AxumMessage::Close(_) => break,
                        AxumMessage::Ping(_) | AxumMessage::Pong(_) => {}
                        _ => return Err(stream_denied()),
                    }
                }
                outgoing = media.incoming.recv() => {
                    let Some(outgoing) = outgoing else { break };
                    tokio::time::timeout(
                        Duration::from_secs(2),
                        socket.send(AxumMessage::Binary(outgoing?)),
                    )
                    .await
                    .map_err(|_| stream_denied())?
                    .map_err(|_| stream_denied())?;
                }
            }
        }
        Ok(())
    }
    .await;
    media.stopped.cancel();
    result
}

async fn attached_personal_user(
    host: &ApplicationHost,
    token: &str,
) -> TalosResult<talos_auth::RequestIdentity> {
    use talos_auth::CloudSessionCache;
    let home = host.config.talos_paths().talos_home;
    let candidate = tokio::task::spawn_blocking(move || {
        CloudSessionCache::for_talos_home(home).load_candidate(CloudSessionCache::now_ms())
    })
    .await
    .map_err(|error| TalosError::internal_with_source("Read local login.", error))??;
    let denied = || TalosError::new(ErrorCode::Unauthenticated, "Sign in to this Talos profile.");
    let login = candidate
        .filter(|login| {
            login.access_token == token
                && !token.is_empty()
                && login.cloud_api_base_url.trim_end_matches('/')
                    == host.config.cloud.api_base_url.trim_end_matches('/')
        })
        .ok_or_else(denied)?;
    let identity = host.auth_service.verify_access_token(token).await?;
    if identity.auth_disabled
        || identity.user_id.is_empty()
        || identity.user_id != login.user.user_id
    {
        return Err(denied());
    }
    Ok(identity)
}

fn same_origin(headers: &HeaderMap) -> bool {
    let Some(host) = headers.get("host").and_then(|value| value.to_str().ok()) else {
        return false;
    };
    let Some(origin) = headers
        .get("origin")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| url::Url::parse(value).ok())
    else {
        return false;
    };
    matches!(origin.scheme(), "http" | "https")
        && origin.username().is_empty()
        && origin.password().is_none()
        && origin.path() == "/"
        && origin.query().is_none()
        && origin.fragment().is_none()
        && origin[url::Position::BeforeHost..url::Position::AfterPort].eq_ignore_ascii_case(host)
}

fn stream_denied() -> TalosError {
    TalosError::new(
        ErrorCode::PermissionDenied,
        "Desktop stream admission or framing was rejected.",
    )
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
            Some(Message::Binary(data))
                if !data.is_empty() && data.len() <= MAX_DESKTOP_FRAME_BYTES =>
            {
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
