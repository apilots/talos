//! Same-origin viewer endpoint. Browser credentials appear only in the first message.
mod exchange;
use super::remote_auth::RemoteRequestProof;
use super::remote_ingress::RestrictedIngressState;
use super::request_scope::ProductJson;
pub(super) use exchange::{TicketIssuer, ViewerTickets};
use tokio_util::sync::CancellationToken;

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RemoteTicket {
    ticket: String,
    route_session: String,
    device_proof: String,
}
use super::{
    access::{delegated_actor, shared_actor},
    auth::RelayDelegatedAuth,
    errors::{api_success, ApiError},
    state::HttpApiState,
};
use axum::{
    extract::{
        ws::{Message, WebSocketUpgrade},
        Query, State,
    },
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use std::{sync::Arc, time::Duration};
use talos_auth::RequestIdentity;
use talos_error::{ErrorCode, TalosError, TalosResult};
use tokio::sync::{mpsc, OwnedSemaphorePermit};

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Ticket {
    ticket: String,
    #[serde(rename = "accessToken")]
    access_token: Option<String>,
}

pub(super) async fn open_desktop_response(
    state: &HttpApiState,
    actor: &talos_auth::Actor,
    delegated: bool,
    issuer: Option<TicketIssuer>,
    request: talos_types::DesktopOpenRequest,
) -> Result<Response, ApiError> {
    let mut grant = state
        .gateway
        .open_desktop(actor, request)
        .await
        .map_err(ApiError::from_talos_error)?;
    let registration = if let Some(issuer) = issuer {
        issuer
            .issue(&mut grant)
            .map_err(ApiError::from_talos_error)?;
        None
    } else if delegated {
        Some(
            talos_app_protocol::relay::RelayRouteRegistration::from_desktop_grant(&grant)
                .map_err(ApiError::from_talos_error)?,
        )
    } else {
        None
    };
    let mut response = (
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        api_success(grant),
    )
        .into_response();
    if let Some(registration) = registration {
        response.extensions_mut().insert(registration);
    }
    Ok(response)
}

pub(super) async fn open(
    State(state): State<Arc<HttpApiState>>,
    auth: axum::extract::Extension<RequestIdentity>,
    delegated: Option<axum::extract::Extension<RelayDelegatedAuth>>,
    issuer: Option<axum::Extension<TicketIssuer>>,
    ProductJson(request): ProductJson<talos_types::DesktopOpenRequest>,
) -> Result<Response, ApiError> {
    let actor = delegated_actor(&auth.0, delegated.as_ref().map(|ext| &ext.0));
    open_desktop_response(
        &state,
        &actor,
        delegated.is_some(),
        issuer.map(|i| i.0),
        request,
    )
    .await
}
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ViewerQuery {
    stream_id: Option<String>,
}

fn prepare_remote_upgrade(
    remote: &RestrictedIngressState,
    query: &ViewerQuery,
    uri: &axum::http::Uri,
) -> Result<OwnedSemaphorePermit, StatusCode> {
    if remote.is_quiescing_or_later() {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    if !query
        .stream_id
        .as_deref()
        .is_some_and(|id| !id.is_empty() && id.len() <= 128)
        || uri
            .query()
            .is_none_or(|q| !q.starts_with("streamId=") || q.contains('&'))
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    match remote.try_acquire_desktop_pending_slot() {
        Some(permit) => Ok(permit),
        None if remote.is_quiescing_or_later() => Err(StatusCode::SERVICE_UNAVAILABLE),
        None => Err(StatusCode::TOO_MANY_REQUESTS),
    }
}

pub(super) async fn stream(
    State(state): State<Arc<HttpApiState>>,
    Query(query): Query<ViewerQuery>,
    headers: HeaderMap,
    uri: axum::http::Uri,
    remote: Option<axum::Extension<Arc<RestrictedIngressState>>>,
    ws: WebSocketUpgrade,
) -> Result<Response, StatusCode> {
    let mut slot = if let Some(remote) = &remote {
        Some(prepare_remote_upgrade(remote, &query, &uri)?)
    } else {
        if !same_origin(&headers) {
            return Err(StatusCode::FORBIDDEN);
        }
        None
    };
    Ok(ws
        .max_message_size(64 * 1024)
        .max_frame_size(64 * 1024)
        .write_buffer_size(32 * 1024)
        .max_write_buffer_size(128 * 1024)
        .on_upgrade(move |mut socket| async move {
            let remote = remote.map(|axum::Extension(remote)| remote);
            if let Err(error) =
                view(&state, remote.as_ref(), uri, query, &mut socket, &mut slot).await
            {
                talos_logging::report_error(&error);
            }
            // A stalled close handshake must not keep a media lease alive.
            close_socket(remote.as_ref(), &mut socket).await;
            drop(slot);
        }))
}

async fn close_socket(
    remote: Option<&Arc<RestrictedIngressState>>,
    socket: &mut axum::extract::ws::WebSocket,
) {
    if let Some(remote) = remote {
        if remote.is_quiescing_or_later() {
            return;
        }
        tokio::select! {
            biased;
            () = remote.wait_for_shutdown() => {}
            _ = tokio::time::timeout(Duration::from_millis(250), socket.send(Message::Close(None))) => {}
        }
    } else {
        let _ = tokio::time::timeout(
            Duration::from_millis(250),
            socket.send(Message::Close(None)),
        )
        .await;
    }
}

async fn wait_remote_shutdown(remote: Option<&Arc<RestrictedIngressState>>) {
    if let Some(remote) = remote {
        remote.wait_for_shutdown().await;
    } else {
        std::future::pending::<()>().await;
    }
}

async fn view(
    state: &HttpApiState,
    remote: Option<&Arc<RestrictedIngressState>>,
    uri: axum::http::Uri,
    query: ViewerQuery,
    socket: &mut axum::extract::ws::WebSocket,
    slot: &mut Option<OwnedSemaphorePermit>,
) -> TalosResult<()> {
    let (actor, ticket, cancel) = admit_stream(
        state,
        remote,
        &uri,
        query.stream_id.as_deref(),
        socket,
        slot,
    )
    .await?;
    let session = async {
        let mut media = state
            .gateway
            .consume_desktop_ticket(&actor, ticket, query.stream_id.as_deref())
            .await?;
        drive_media_loop(socket, &media.stopped, &media.outgoing, &mut media.incoming).await
    };
    run_cancellable_session(remote, &cancel, session).await
}

async fn admit_stream(
    state: &HttpApiState,
    remote: Option<&Arc<RestrictedIngressState>>,
    uri: &axum::http::Uri,
    stream: Option<&str>,
    socket: &mut axum::extract::ws::WebSocket,
    slot: &mut Option<OwnedSemaphorePermit>,
) -> TalosResult<(talos_auth::Actor, String, CancellationToken)> {
    if let Some(remote) = remote {
        admit_remote_stream(remote, uri, stream.ok_or_else(denied)?, socket, slot).await
    } else {
        let message = tokio::time::timeout(Duration::from_secs(5), socket.recv())
            .await
            .map_err(|_| denied())?
            .ok_or_else(denied)?
            .map_err(|_| denied())?;
        let Message::Text(text) = message else {
            return Err(denied());
        };
        if text.len() > 8192 {
            return Err(denied());
        }
        let ticket: Ticket = serde_json::from_str(&text).map_err(|_| denied())?;
        let identity = stream_identity(state, ticket.access_token.as_deref())?;
        Ok((
            shared_actor(&identity),
            ticket.ticket,
            CancellationToken::new(),
        ))
    }
}

async fn admit_remote_stream(
    remote: &Arc<RestrictedIngressState>,
    uri: &axum::http::Uri,
    stream: &str,
    socket: &mut axum::extract::ws::WebSocket,
    slot: &mut Option<OwnedSemaphorePermit>,
) -> TalosResult<(talos_auth::Actor, String, CancellationToken)> {
    let handshake = async {
        let message = socket
            .recv()
            .await
            .ok_or_else(denied)?
            .map_err(|_| denied())?;
        let Message::Text(text) = message else {
            return Err(denied());
        };
        if text.len() > 8192 {
            return Err(denied());
        }
        let message: RemoteTicket = serde_json::from_str(&text).map_err(|_| denied())?;
        if message.ticket.trim().is_empty()
            || message.route_session.trim().is_empty()
            || message.device_proof.trim().is_empty()
        {
            return Err(denied());
        }
        let proof = RemoteRequestProof {
            session_token: message.route_session,
            device_proof: message.device_proof,
        };
        let target = uri.path_and_query().ok_or_else(denied)?.as_str();
        let binding =
            talos_types::computer_request_binding("GET", target, message.ticket.as_bytes(), "", "");
        let auth = remote
            .authorize(&binding, proof, super::remote_product::scope())
            .await?;
        Ok::<_, TalosError>((auth, message.ticket))
    };
    let (auth, ticket) = tokio::select! {
        biased;
        () = remote.wait_for_shutdown() => return Err(shutdown_error()),
        outcome = tokio::time::timeout(remote.desktop_handshake_timeout(), handshake) => {
            outcome.map_err(|_| denied())??
        }
    };
    if auth.cancellation.is_cancelled() {
        return Err(denied());
    }
    // Reserve one of the 16 active viewer slots only after route proof verification
    // succeeds and before connecting the viewer, then release the anonymous pending slot.
    let active_slot = match remote.try_acquire_desktop_slot() {
        Some(permit) => permit,
        None if remote.is_quiescing_or_later() => return Err(shutdown_error()),
        None => return Err(viewer_capacity_exhausted()),
    };
    let scope = auth.principal.access_scope.ok_or_else(denied)?;
    let ticket = remote.viewer_tickets.redeem(&ticket, stream, scope)?;
    *slot = Some(active_slot);
    let actor = delegated_actor(
        &auth.principal.to_request_identity(),
        Some(&RelayDelegatedAuth),
    );
    Ok((actor, ticket, auth.cancellation))
}

async fn drive_media_loop(
    socket: &mut axum::extract::ws::WebSocket,
    stopped: &CancellationToken,
    outgoing: &mpsc::Sender<Vec<u8>>,
    incoming: &mut mpsc::Receiver<TalosResult<Vec<u8>>>,
) -> TalosResult<()> {
    loop {
        tokio::select! {
            _ = stopped.cancelled() => break,
            client_frame = socket.recv() => {
                let Some(client_frame) = client_frame else { break };
                match client_frame.map_err(|_| denied())? {
                    Message::Binary(bytes) if !bytes.is_empty() && bytes.len() <= 64 * 1024 => {
                        tokio::time::timeout(Duration::from_secs(2), outgoing.send(bytes))
                            .await.map_err(|_| denied())?.map_err(|_| denied())?;
                    }
                    Message::Close(_) => break,
                    Message::Ping(_) | Message::Pong(_) => {}
                    _ => return Err(denied()),
                }
            }
            host_frame = incoming.recv() => {
                let Some(host_frame) = host_frame else { break };
                tokio::time::timeout(Duration::from_secs(2), socket.send(Message::Binary(host_frame?)))
                    .await.map_err(|_| denied())?.map_err(|_| denied())?;
            }
        }
    }
    Ok(())
}

async fn run_cancellable_session<Fut>(
    remote: Option<&Arc<RestrictedIngressState>>,
    cancel: &CancellationToken,
    session: Fut,
) -> TalosResult<()>
where
    Fut: std::future::Future<Output = TalosResult<()>>,
{
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(denied()),
        () = wait_remote_shutdown(remote) => Err(shutdown_error()),
        outcome = session => outcome,
    }
}
/// Stream admission consumes the same verified local identity as other data APIs.
pub(super) fn stream_identity(
    state: &HttpApiState,
    access_token: Option<&str>,
) -> TalosResult<RequestIdentity> {
    if state.auth_disabled {
        Ok(RequestIdentity::auth_disabled())
    } else {
        state
            .auth_service
            .local_identity(access_token.ok_or_else(denied)?)
    }
}
fn denied() -> TalosError {
    TalosError::new(
        ErrorCode::PermissionDenied,
        "Desktop stream admission or framing was rejected.",
    )
}
fn viewer_capacity_exhausted() -> TalosError {
    TalosError::new(
        ErrorCode::ServiceUnavailable,
        "Desktop viewer capacity exhausted.",
    )
}
fn shutdown_error() -> TalosError {
    TalosError::new(
        ErrorCode::ServiceUnavailable,
        "Restricted ingress is shutting down.",
    )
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_missing_cross_origin_and_credential_origins() {
        let mut headers = HeaderMap::new();
        headers.insert("host", "talos.example".parse().unwrap());
        for origin in [
            None,
            Some("null"),
            Some("https://attacker.example"),
            Some("https://talos.example.attacker.example"),
            Some("https://user@talos.example"),
            Some("https://talos.example/path"),
        ] {
            headers.remove("origin");
            if let Some(origin) = origin {
                headers.insert("origin", origin.parse().unwrap());
            }
            assert!(!same_origin(&headers));
        }
        headers.insert("origin", "https://talos.example".parse().unwrap());
        assert!(same_origin(&headers));
    }
}
