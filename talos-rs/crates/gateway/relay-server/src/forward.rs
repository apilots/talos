use crate::{
    state::{self, Chunk, Connection, Stream, StreamGuard},
    RelayServer,
};
use axum::{
    body::{Body, HttpBody},
    http::{HeaderMap, HeaderName, HeaderValue, Request, Response},
};
use futures_util::{stream, StreamExt};
use std::{
    sync::{atomic::Ordering, Arc},
    time::Duration,
};
use talos_app_protocol::relay::{
    RelayHeader, RelayLane, RelayPreviewOrigin, RelayRequestHead, RelayToHost, RELAY_CHUNK_BYTES,
};
use talos_error::{ErrorCode, TalosError, TalosResult};

impl RelayServer {
    pub(super) async fn send_request(
        &self,
        connection: Arc<Connection>,
        request: Request<Body>,
        principal: crate::RelayLeasePrincipal,
        identity: talos_app_protocol::relay::RelayRequestIdentity,
        registration_context: crate::admission::ResponseRegistration<'_>,
    ) -> TalosResult<Response<Body>> {
        let excluded = connection_tokens(request.headers());
        if request.headers().contains_key("upgrade")
            || excluded.iter().any(|name| name == "upgrade")
        {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "WebSocket upgrades use the existing node media transport.",
            ));
        }
        let id = self
            .inner
            .next_stream
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                value.checked_add(1)
            })
            .map_err(|_| state::unavailable())?;
        let lane = request
            .extensions()
            .get::<RelayLane>()
            .copied()
            .unwrap_or(RelayLane::Interactive);
        let (mut parts, body) = request.into_parts();
        let callback_origin = parts
            .extensions
            .get::<talos_app_protocol::relay::RelayCallbackOrigin>()
            .map(|origin| origin.0.clone());
        let head = RelayRequestHead {
            stream_id: id,
            identity,
            method: parts.method.to_string(),
            path_and_query: parts
                .uri
                .path_and_query()
                .map_or("/", |value| value.as_str())
                .into(),
            headers: export_headers(&parts.headers, &excluded)?,
            lane,
            callback_origin,
            access_scope: parts
                .extensions
                .get::<talos_app_protocol::relay::AccessScope>()
                .copied(),
            preview_origin: parts
                .extensions
                .get::<RelayPreviewOrigin>()
                .map(|origin| origin.0.clone()),
        };
        let request_uri = parts.uri;
        head.validate()?;
        let (pending, reply, mut receiver) = Stream::new();
        let mut guard = connection.admit(id, pending.clone(), &principal).await?;
        connection
            .outgoing
            .send_head(RelayToHost::RequestHead { head }, || {
                self.validate_dispatch(&connection, &principal, &parts.extensions)
            })
            .await?;
        if let Some(lifetime) = parts.extensions.get::<crate::RelayStreamLifetime>() {
            guard.watch(lifetime);
        }
        // The body implementation is authoritative, including for GET requests
        // that carry a payload. Avoid an upload task only for a proven EOF.
        if body.is_end_stream() {
            tokio::select! {
                biased;
                _ = pending.cancel.cancelled() => return Err(state::cancelled()),
                result = connection.outgoing.send(lane, RelayToHost::End { stream_id: id }) => result?,
            }
        } else {
            let sending = connection.clone();
            let upload = pending.clone();
            tokio::spawn(async move {
                if let Err(error) = send_body(sending.clone(), upload.clone(), id, lane, body).await
                {
                    if !upload.cancel.is_cancelled() && !sending.cancel.is_cancelled() {
                        let _ = sending.outgoing.control(RelayToHost::Failure {
                            stream_id: id,
                            error: error.to_api_error(),
                        });
                        upload.fail(error).await;
                    }
                }
            });
        }
        let head = tokio::select! {
            _=connection.cancel.cancelled()=>return Err(state::unavailable()),
            result=tokio::time::timeout(Duration::from_secs(300),reply)=>result.map_err(|_|state::unavailable())?.map_err(|_|state::unavailable())??,
        };
        if (200..300).contains(&head.status) {
            if let Err(error) = registration_context.validate(
                &request_uri,
                &parts.extensions,
                head.route_registration.as_ref(),
            ) {
                pending.fail(error.clone()).await;
                let _ = connection
                    .outgoing
                    .control(RelayToHost::Cancel { stream_id: id });
                return Err(error);
            }
            if let Some(registration) = head.route_registration.as_ref() {
                if !registration_context.is_current(&connection) {
                    let error = state::unavailable();
                    pending.fail(error.clone()).await;
                    return Err(error);
                }
                if let Err(error) = registration_context
                    .register(&connection, registration, &mut parts.extensions, &principal)
                    .await
                {
                    pending.fail(error.clone()).await;
                    let _ = connection
                        .outgoing
                        .control(RelayToHost::Cancel { stream_id: id });
                    return Err(error);
                }
            }
        }
        let mut headers = import_headers(head.headers)?;
        // Only a final, closed response can use the single-frame path.
        // Never wait for another frame or consume a live stream speculatively.
        let complete = if pending.response_ended.load(Ordering::Acquire)
            && receiver.is_closed()
            && receiver.len() == 1
        {
            receiver.try_recv().ok()
        } else {
            None
        };
        let body = if let Some(chunk) = complete {
            let mut item = Some(match chunk {
                Chunk::Data { sequence, bytes } => {
                    let consumed = pending.incoming.lock().await.window.consume(sequence);
                    if consumed.is_ok()
                        && head.status == 200
                        && parts.method == axum::http::Method::GET
                    {
                        headers
                            .entry(axum::http::header::CONTENT_LENGTH)
                            .or_insert_with(|| HeaderValue::from(bytes.len()));
                    }
                    consumed.map(|_| bytes)
                }
                Chunk::Failure(error) => Err(error),
            });
            Body::from_stream(stream::poll_fn(move |_| {
                let _keep_slot = &guard;
                std::task::Poll::Ready(item.take())
            }))
        } else {
            let response_state = ResponseState {
                receiver,
                connection,
                pending,
                stream_id: id,
                _guard: guard,
            };
            Body::from_stream(stream::unfold(response_state, |mut state| async move {
                let next = state.receiver.recv().await;
                match next {
                    Some(Chunk::Data { sequence, bytes }) => {
                        let acknowledged =
                            state.pending.incoming.lock().await.window.consume(sequence);
                        let result = acknowledged
                            .and_then(|acknowledged| {
                                // Window is cumulative. Return credit in half-window
                                // increments while the peer can still use it.
                                if acknowledged
                                    % (talos_app_protocol::relay::RELAY_WINDOW_FRAMES / 2)
                                    != 0
                                    || state.pending.response_ended.load(Ordering::Acquire)
                                    || state.pending.cancel.is_cancelled()
                                {
                                    return Ok(());
                                }
                                state.connection.outgoing.control(RelayToHost::Window {
                                    stream_id: state.stream_id,
                                    acknowledged,
                                })
                            })
                            .map(|()| bytes);
                        Some((result, state))
                    }
                    Some(Chunk::Failure(error)) => Some((Err(error), state)),
                    None => None,
                }
            }))
        };
        let mut response = Response::builder()
            .status(head.status)
            .body(body)
            .map_err(|error| {
                TalosError::internal_with_source("Build product relay response.", error)
            })?;
        *response.headers_mut() = headers;
        Ok(response)
    }
}
struct ResponseState {
    receiver: tokio::sync::mpsc::Receiver<Chunk>,
    connection: Arc<Connection>,
    pending: Arc<Stream>,
    stream_id: u64,
    _guard: StreamGuard,
}
async fn send_body(
    connection: Arc<Connection>,
    stream: Arc<Stream>,
    id: u64,
    lane: RelayLane,
    body: Body,
) -> TalosResult<()> {
    let mut chunks = body.into_data_stream();
    loop {
        let chunk = tokio::select! {
            _=connection.cancel.cancelled()=>return Err(state::unavailable()),
            _=stream.cancel.cancelled()=>return Err(state::unavailable()),
            value=chunks.next()=>value,
        };
        let Some(chunk) = chunk else { break };
        let mut chunk = chunk.map_err(|error| {
            TalosError::internal_with_source("Read product relay request body.", error)
        })?;
        while !chunk.is_empty() {
            let sequence = stream.reserve(&connection.cancel).await?;
            let data = chunk.split_to(chunk.len().min(RELAY_CHUNK_BYTES)).to_vec();
            tokio::select! {
                _=stream.cancel.cancelled()=>return Err(state::unavailable()),
                result=connection.outgoing.send(lane,RelayToHost::Data {stream_id:id,sequence,data})=>result?,
            }
        }
    }
    // Same lane as Data preserves request-body ordering on the socket.
    tokio::select! {
        _=stream.cancel.cancelled()=>Err(state::unavailable()),
        result=connection.outgoing.send(lane,RelayToHost::End {stream_id:id})=>result,
    }
}
fn connection_tokens(headers: &HeaderMap) -> Vec<String> {
    headers
        .get_all("connection")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(|v| v.trim().to_ascii_lowercase())
        .collect()
}
fn hop_header(name: &str) -> bool {
    matches!(
        name,
        "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
            | "host"
    )
}
fn export_headers(headers: &HeaderMap, excluded: &[String]) -> TalosResult<Vec<RelayHeader>> {
    headers
        .iter()
        .filter(|(name, _)| {
            !hop_header(name.as_str()) && !excluded.iter().any(|value| value == name.as_str())
        })
        .map(|(name, value)| {
            Ok(RelayHeader {
                name: name.to_string(),
                value: value
                    .to_str()
                    .map_err(|error| {
                        TalosError::from_source(
                            ErrorCode::InvalidRequest,
                            "Invalid product relay header.",
                            error,
                        )
                    })?
                    .into(),
            })
        })
        .collect()
}
fn import_headers(headers: Vec<RelayHeader>) -> TalosResult<HeaderMap> {
    let mut result = HeaderMap::new();
    let excluded: Vec<String> = headers
        .iter()
        .filter(|h| h.name.eq_ignore_ascii_case("connection"))
        .flat_map(|h| h.value.split(','))
        .map(|v| v.trim().to_ascii_lowercase())
        .collect();
    for header in headers {
        let mut lower = header.name;
        lower.make_ascii_lowercase();
        if hop_header(&lower) || excluded.contains(&lower) {
            continue;
        }
        let name = HeaderName::from_bytes(lower.as_bytes()).map_err(|error| {
            TalosError::from_source(
                ErrorCode::InvalidRequest,
                "Invalid product relay response header.",
                error,
            )
        })?;
        let value = HeaderValue::from_str(&header.value).map_err(|error| {
            TalosError::from_source(
                ErrorCode::InvalidRequest,
                "Invalid product relay response header.",
                error,
            )
        })?;
        result.append(name, value);
    }
    Ok(result)
}
