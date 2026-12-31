//! Same-origin viewer endpoint. Browser credentials appear only in the first message.
use super::remote_auth::RemoteRequestProof;
use super::remote_ingress::RestrictedIngressState;
use super::request_scope::ProductJson;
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
    request: talos_types::DesktopOpenRequest,
) -> Result<Response, ApiError> {
    let grant = state
        .gateway
        .open_desktop(actor, request)
        .await
        .map_err(ApiError::from_talos_error)?;
    let registration = if delegated {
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
    ProductJson(request): ProductJson<talos_types::DesktopOpenRequest>,
) -> Result<Response, ApiError> {
    let actor = delegated_actor(&auth.0, delegated.as_ref().map(|ext| &ext.0));
    open_desktop_response(&state, &actor, delegated.is_some(), request).await
}
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ViewerQuery {
    stream_id: Option<String>,
}

pub(super) async fn stream(
    State(state): State<Arc<HttpApiState>>,
    Query(query): Query<ViewerQuery>,
    headers: HeaderMap,
    uri: axum::http::Uri,
    remote: Option<axum::Extension<Arc<RestrictedIngressState>>>,
    ws: WebSocketUpgrade,
) -> Result<Response, StatusCode> {
    let slot = if let Some(remote) = &remote {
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
        Some(
            remote
                .desktop_slots
                .clone()
                .try_acquire_owned()
                .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?,
        )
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
            let _slot = slot;
            if let Err(error) = view(&state, remote.as_deref(), uri, query, &mut socket).await {
                talos_logging::report_error(&error);
            }
            // A stalled close handshake must not keep a media lease alive.
            let _ = tokio::time::timeout(Duration::from_millis(250), socket.close()).await;
        }))
}

async fn view(
    state: &HttpApiState,
    remote: Option<&Arc<RestrictedIngressState>>,
    uri: axum::http::Uri,
    query: ViewerQuery,
    socket: &mut axum::extract::ws::WebSocket,
) -> TalosResult<()> {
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
    let (actor, ticket, cancel) = if let Some(remote) = remote {
        let message: RemoteTicket = serde_json::from_str(&text).map_err(|_| denied())?;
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
        let actor = delegated_actor(
            &auth.principal.to_request_identity(),
            Some(&RelayDelegatedAuth),
        );
        (actor, message.ticket, auth.cancellation)
    } else {
        let ticket: Ticket = serde_json::from_str(&text).map_err(|_| denied())?;
        let identity = stream_identity(state, ticket.access_token.as_deref())?;
        (
            shared_actor(&identity),
            ticket.ticket,
            CancellationToken::new(),
        )
    };
    let session = async {
        let mut media = state
            .gateway
            .consume_desktop_ticket(&actor, ticket, query.stream_id.as_deref())
            .await?;
        loop {
            tokio::select! {
                _ = media.stopped.cancelled() => break,
                incoming = socket.recv() => {
                    let Some(incoming) = incoming else { break };
                    match incoming.map_err(|_| denied())? {
                        Message::Binary(bytes) if !bytes.is_empty() && bytes.len() <= 64 * 1024 => {
                            tokio::time::timeout(Duration::from_secs(2), media.outgoing.send(bytes))
                                .await.map_err(|_| denied())?.map_err(|_| denied())?;
                        }
                        Message::Close(_) => break,
                        Message::Ping(_) | Message::Pong(_) => {}
                        _ => return Err(denied()),
                    }
                }
                outgoing = media.incoming.recv() => {
                    let Some(outgoing) = outgoing else { break };
                    tokio::time::timeout(Duration::from_secs(2), socket.send(Message::Binary(outgoing?)))
                        .await.map_err(|_| denied())?.map_err(|_| denied())?;
                }
            }
        }
        Ok(())
    };
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(denied()),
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
