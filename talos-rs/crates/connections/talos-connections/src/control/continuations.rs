//! Single-use OAuth and Desktop exchanges bound to the original authorization.

use super::edge::{allowed_origin_header, is_same_origin};
use super::{actor_from_identity, ApiError, ConnectionsServer};
use axum::body::Body;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{RawQuery, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, Request, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use std::sync::Arc;
use std::time::Duration;
use talos_app_protocol::relay::RelayMediaKind;
use talos_auth::Actor;
use talos_error::{ErrorCode, TalosError, TalosResult};

const MAX_DESKTOP_FRAME_BYTES: usize = 64 * 1024;
const MAX_DESKTOP_TICKET_BYTES: usize = 8 * 1024;
const MAX_OAUTH_QUERY_BYTES: usize = 8 * 1024;
const MAX_OAUTH_STATE_BYTES: usize = 4 * 1024;

pub(super) async fn mcp_oauth_callback_handler(
    State(server): State<Arc<ConnectionsServer>>,
    RawQuery(raw_query): RawQuery,
) -> Response {
    let result: TalosResult<Response> = async {
        let query = raw_query
            .filter(|q| q.len() <= MAX_OAUTH_QUERY_BYTES)
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::InvalidRequest,
                    "OAuth callback query is invalid.",
                )
            })?;
        let state = extract_single_oauth_state(&query)?;
        let (route, admission, attachment) = server.oauth_callbacks.consume_admitted(&state)?;
        let denied = || {
            TalosError::new(
                ErrorCode::PermissionDenied,
                "Callback authorization expired.",
            )
        };
        let attachment = attachment.ok_or_else(denied)?;
        if admission.is_none() && server.config.public_forwarder.is_some() {
            return Err(denied());
        }
        let mut req = Request::builder()
            .method(Method::GET)
            .uri(format!("/v1/mcp/oauth/callback?{query}"))
            .body(Body::empty())
            .map_err(|e| {
                TalosError::internal_with_source("Build OAuth callback relay request.", e)
            })?;
        req.extensions_mut().insert(attachment.clone());
        if let Some(guard) = &admission {
            req.extensions_mut().insert(guard.lifetime());
            req.extensions_mut().insert(guard.clone());
        }
        let actor = Actor::regular(route.owner_user_id);
        let response = tokio::select! {
            biased;
            () = attachment.cancelled() => return Err(denied()),
            () = device_revoked(admission.as_ref()) => return Err(denied()),
            response = server.relay.forward(&actor, &route.computer_id, req) => response?,
        };
        use futures_util::StreamExt;
        let (parts, body) = response.into_parts();
        let body = body.into_data_stream().take_until(async move {
            tokio::select! {
                () = attachment.cancelled() => (),
                () = device_revoked(admission.as_ref()) => (),
            }
        });
        Ok(Response::from_parts(parts, Body::from_stream(body)))
    }
    .await;
    let mut response = result.unwrap_or_else(|e| ApiError(e).into_response());
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
        .headers_mut()
        .insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    response
}

fn extract_single_oauth_state(query: &str) -> TalosResult<String> {
    let invalid = || {
        TalosError::new(
            ErrorCode::InvalidRequest,
            "OAuth callback state parameter is invalid.",
        )
    };
    let mut state = None;
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        if key == "state"
            && (value.is_empty()
                || value.len() > MAX_OAUTH_STATE_BYTES
                || state.replace(value.into_owned()).is_some())
        {
            return Err(invalid());
        }
    }
    state.ok_or_else(invalid)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DesktopStreamQuery {
    stream_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DesktopTicketMessage {
    ticket: String,
    #[serde(rename = "accessToken")]
    access_token: Option<String>,
    #[serde(rename = "deviceProof")]
    device_proof: Option<String>,
}

pub(super) async fn desktop_stream_handler(
    State(server): State<Arc<ConnectionsServer>>,
    axum::extract::Query(query): axum::extract::Query<DesktopStreamQuery>,
    headers: HeaderMap,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
    ws: WebSocketUpgrade,
) -> Result<Response, StatusCode> {
    if headers.contains_key(header::ORIGIN)
        && !is_same_origin(&server, &headers)
        && allowed_origin_header(&server, &headers).is_none()
    {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok(ws
        .max_message_size(MAX_DESKTOP_FRAME_BYTES)
        .max_frame_size(MAX_DESKTOP_FRAME_BYTES)
        .write_buffer_size(32 * 1024)
        .max_write_buffer_size(128 * 1024)
        .on_upgrade(move |socket| serve_desktop_socket(server, query.stream_id, uri, socket)))
}

async fn serve_desktop_socket(
    server: Arc<ConnectionsServer>,
    expected_stream_id: Option<String>,
    uri: Uri,
    mut socket: WebSocket,
) {
    let result: TalosResult<()> = async {
        let msg = tokio::time::timeout(Duration::from_secs(5), socket.recv())
            .await
            .map_err(|_| desktop_denied())?
            .ok_or_else(desktop_denied)?
            .map_err(|_| desktop_denied())?;
        let Message::Text(text) = msg else {
            return Err(desktop_denied());
        };
        if text.len() > MAX_DESKTOP_TICKET_BYTES {
            return Err(desktop_denied());
        }
        let ticket_msg: DesktopTicketMessage =
            serde_json::from_str(&text).map_err(|_| desktop_denied())?;
        let token = ticket_msg
            .access_token
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .ok_or_else(desktop_denied)?;
        let actor = actor_from_identity(server.authenticate_token(token).await?);
        let (route, admission, attachment) = server.desktop_tickets.consume_admitted(
            &actor,
            &ticket_msg.ticket,
            expected_stream_id.as_deref(),
            |computer, admission| {
                let Some(guard) = admission else {
                    return if server.config.public_forwarder.is_some() {
                        Err(desktop_denied())
                    } else {
                        Ok(())
                    };
                };
                expected_stream_id.as_ref().ok_or_else(desktop_denied)?;
                guard.verify_exchange(
                    computer,
                    uri.path_and_query().ok_or_else(desktop_denied)?.as_str(),
                    &ticket_msg.ticket,
                    ticket_msg.device_proof.as_deref().ok_or_else(desktop_denied)?,
                    &crate::http_routes::proof_fingerprint(token),
                )
            },
        )?;
        let attachment = attachment.ok_or_else(desktop_denied)?;
        let mut context = axum::http::Extensions::new();
        context.insert(attachment.clone());
        if let Some(guard) = &admission {
            context.insert(guard.clone());
        }
        let exchange = async {
            let mut media = server
                .relay
                .open_media_with_context(
                    &actor,
                    &route.computer_id,
                    route.stream_id,
                    ticket_msg.ticket,
                    RelayMediaKind::Desktop,
                    context,
                )
                .await?;
            loop {
                tokio::select! {
                    biased;
                    _ = media.cancel.cancelled() => break,
                    incoming = socket.recv() => {
                        let Some(incoming) = incoming else { break; };
                        match incoming.map_err(|_| desktop_denied())? {
                            Message::Binary(bytes) if !bytes.is_empty() && bytes.len() <= MAX_DESKTOP_FRAME_BYTES => {
                                tokio::time::timeout(Duration::from_secs(2), media.tx.send(bytes))
                                    .await
                                    .map_err(|_| desktop_denied())?
                                    .map_err(|_| desktop_denied())?;
                            }
                            Message::Close(_) => break,
                            Message::Ping(_) | Message::Pong(_) => {}
                            _ => return Err(desktop_denied()),
                        }
                    }
                    outgoing = media.rx.recv() => {
                        let Some(outgoing) = outgoing else { break; };
                        tokio::time::timeout(
                            Duration::from_secs(2),
                            socket.send(Message::Binary(outgoing?.to_vec())),
                        )
                        .await
                        .map_err(|_| desktop_denied())?
                        .map_err(|_| desktop_denied())?;
                    }
                }
            }
            Ok(())
        };
        tokio::select! {
            biased;
            () = attachment.cancelled() => Err(desktop_denied()),
            () = device_revoked(admission.as_ref()) => Err(desktop_denied()),
            result = exchange => result,
        }
    }
    .await;
    if let Err(error) = result {
        talos_logging::report_error(&error);
    }
    let _ = tokio::time::timeout(Duration::from_millis(250), socket.close()).await;
}

async fn device_revoked(admission: Option<&crate::control::device_proof::Admission>) {
    match admission {
        Some(guard) => guard.revoked().await,
        None => std::future::pending().await,
    }
}

fn desktop_denied() -> TalosError {
    TalosError::new(
        ErrorCode::PermissionDenied,
        "Desktop stream admission or framing was rejected.",
    )
}
