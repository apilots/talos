use super::{
    invalid,
    state::{self, Chunk, Connection, Stream},
    RelayHostMediaChannel, RelayMediaHandler,
};
use axum::{
    body::{Body, Bytes},
    http::{HeaderName, HeaderValue, Request},
    Router,
};
use futures_util::{stream, FutureExt, StreamExt};
use std::sync::Arc;
use talos_app_protocol::relay::{
    HostToRelay, RelayHeader, RelayLane, RelayMediaOpen, RelayPreviewOrigin, RelayRequestHead,
    RelayRequestIdentity, RelayResponseHead, RelayRouteRegistration, RelayToHost,
    RELAY_CHUNK_BYTES, RELAY_WINDOW_FRAMES,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use tokio::sync::mpsc;
use tower::ServiceExt;

fn authorize_owner(connection: &Connection, identity: &RelayRequestIdentity) -> TalosResult<()> {
    if identity.0.user_id != connection.owner_user_id {
        return Err(TalosError::new(
            ErrorCode::PermissionDenied,
            "Product relay identity does not own this Host lease.",
        ));
    }
    Ok(())
}

pub(super) async fn dispatch(
    connection: &Arc<Connection>,
    router: &Router,
    media: Option<&RelayMediaHandler>,
    frame: RelayToHost,
) -> TalosResult<()> {
    frame.validate()?;
    if let RelayToHost::RequestHead { head } = frame {
        authorize_owner(connection, &head.identity)?;
        let id = head.stream_id;
        let (pending, receiver) = connection.admit(id).await?;
        let connection = connection.clone();
        let router = router.clone();
        tokio::spawn(async move {
            let outcome = serve(connection.clone(), pending.clone(), router, head, receiver);
            let result = tokio::select! {
                _=connection.cancel.cancelled()=>Ok(()),_=pending.cancel.cancelled()=>Ok(()),result=outcome=>result,
            };
            if let Err(error) = result {
                // A full control queue closes the connection; no failure is hidden.
                let _ = connection.outgoing.control(HostToRelay::Failure {
                    stream_id: id,
                    error: error.to_api_error(),
                });
            }
            pending.cancel.cancel();
            connection.detach(id, &pending).await;
        });
        return Ok(());
    }
    if let RelayToHost::MediaOpen { open } = frame {
        authorize_owner(connection, &open.identity)?;
        let id = open.stream_id;
        let Some(handler) = media else {
            connection.outgoing.control(HostToRelay::Failure {
                stream_id: id,
                error: TalosError::new(
                    ErrorCode::ServiceUnavailable,
                    "Desktop media relay is unavailable.",
                )
                .to_api_error(),
            })?;
            return Ok(());
        };
        let (pending, receiver) = connection.admit(id).await?;
        let connection = connection.clone();
        let handler = handler.clone();
        tokio::spawn(async move {
            let outcome = serve_media(connection.clone(), pending.clone(), handler, open, receiver);
            let result = tokio::select! {
                _ = connection.cancel.cancelled() => Ok(()),
                _ = pending.cancel.cancelled() => Ok(()),
                result = outcome => result,
            };
            if let Err(error) = result {
                let _ = connection.outgoing.control(HostToRelay::Failure {
                    stream_id: id,
                    error: error.to_api_error(),
                });
            }
            pending.cancel.cancel();
            connection.detach(id, &pending).await;
        });
        return Ok(());
    }
    let id = match &frame {
        RelayToHost::Ready { .. }
        | RelayToHost::Error { .. }
        | RelayToHost::RequestHead { .. }
        | RelayToHost::MediaOpen { .. } => {
            return Err(invalid("Product relay readiness cannot be repeated."))
        }
        RelayToHost::Data { stream_id, .. }
        | RelayToHost::End { stream_id }
        | RelayToHost::Window { stream_id, .. }
        | RelayToHost::Cancel { stream_id }
        | RelayToHost::Failure { stream_id, .. } => *stream_id,
    };
    let Some(pending) = connection.streams.lock().await.get(&id).cloned() else {
        return Ok(());
    };
    let result: TalosResult<()> = async {
        match frame {
            RelayToHost::Data { sequence, data, .. } => {
                let mut incoming = pending.incoming.lock().await;
                incoming.window.receive(sequence)?;
                let sender = incoming
                    .sender
                    .as_ref()
                    .ok_or_else(|| invalid("Product request data arrived after end."))?;
                // A handler may drop its request body before producing a response.
                // Accept only frames already covered by credit, without granting more.
                match sender.try_send(Chunk::Data {
                    sequence,
                    bytes: data.into(),
                }) {
                    Ok(()) | Err(mpsc::error::TrySendError::Closed(_)) => {}
                    Err(mpsc::error::TrySendError::Full(_)) => {
                        return Err(invalid(
                            "Product request exceeded its bounded receive queue.",
                        ));
                    }
                }
            }
            RelayToHost::End { .. } => {
                pending.incoming.lock().await.sender.take();
            }
            RelayToHost::Window { acknowledged, .. } => {
                pending.outgoing.lock().await.acknowledge(acknowledged)?;
                pending.credit.notify_one();
            }
            RelayToHost::Cancel { .. } => {
                connection.detach(id, &pending).await;
                pending.fail(state::unavailable()).await;
            }
            RelayToHost::Failure { error, .. } => {
                connection.detach(id, &pending).await;
                pending.fail(error.into()).await;
            }
            _ => unreachable!("request and readiness were handled above"),
        }
        Ok(())
    }
    .await;
    if let Err(error) = result {
        let public = error.to_api_error();
        connection.detach(id, &pending).await;
        pending.fail(error).await;
        connection.outgoing.control(HostToRelay::Failure {
            stream_id: id,
            error: public,
        })?;
    }
    Ok(())
}
struct RequestBody {
    receiver: tokio::sync::mpsc::Receiver<Chunk>,
    connection: Arc<Connection>,
    pending: Arc<Stream>,
    id: u64,
}
async fn serve(
    connection: Arc<Connection>,
    pending: Arc<Stream>,
    router: Router,
    head: RelayRequestHead,
    receiver: tokio::sync::mpsc::Receiver<Chunk>,
) -> TalosResult<()> {
    let id = head.stream_id;
    let lane = head.lane;
    let state = RequestBody {
        receiver,
        connection: connection.clone(),
        pending: pending.clone(),
        id,
    };
    let body = Body::from_stream(stream::unfold(state, |mut state| async move {
        match state.receiver.recv().await {
            Some(Chunk::Data { sequence, bytes }) => {
                let consumed = state.pending.incoming.lock().await.window.consume(sequence);
                let result = consumed
                    .and_then(|acknowledged| {
                        state.connection.outgoing.control(HostToRelay::Window {
                            stream_id: state.id,
                            acknowledged,
                        })
                    })
                    .map(|()| bytes);
                Some((result, state))
            }
            Some(Chunk::Failure(error)) => Some((Err(error), state)),
            None => None,
        }
    }));
    let mut request = Request::builder()
        .method(head.method.as_str())
        .uri(head.path_and_query)
        .body(body)
        .map_err(|error| TalosError::internal_with_source("Build product request.", error))?;
    let mut identity = head.identity;
    request.extensions_mut().insert(crate::SelectedComputer {
        computer_id: talos_types::LOCAL_COMPUTER_ID.into(),
        requested_alias: Some(connection.node_id.clone()),
    });
    identity.0.request_origin = talos_auth::RequestOrigin::Remote;
    request.extensions_mut().insert(identity);
    if let Some(scope) = head.access_scope {
        request.extensions_mut().insert(scope);
    }
    if let Some(origin) = head.callback_origin {
        request
            .extensions_mut()
            .insert(talos_app_protocol::relay::RelayCallbackOrigin(origin));
    }
    if let Some(preview_origin) = head.preview_origin {
        request
            .extensions_mut()
            .insert(RelayPreviewOrigin(preview_origin));
    }
    for header in head.headers {
        if hop_header(&header.name) {
            continue;
        }
        let name = HeaderName::from_bytes(header.name.as_bytes()).map_err(|error| {
            TalosError::from_source(
                talos_error::ErrorCode::InvalidRequest,
                "Invalid product request header.",
                error,
            )
        })?;
        let value = HeaderValue::from_str(&header.value).map_err(|error| {
            TalosError::from_source(
                talos_error::ErrorCode::InvalidRequest,
                "Invalid product request header.",
                error,
            )
        })?;
        request.headers_mut().append(name, value);
    }
    let mut response = match router.oneshot(request).await {
        Ok(response) => response,
        Err(never) => match never {},
    };
    if response.status().as_u16() < 200 {
        return Err(invalid("HTTP upgrades are not product body streams."));
    }
    let route_registration = response.extensions_mut().remove::<RelayRouteRegistration>();
    let excluded: Vec<String> = response
        .headers()
        .get_all("connection")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(|value| value.trim().to_ascii_lowercase())
        .collect();
    let headers = response
        .headers()
        .iter()
        .filter(|(name, _)| {
            !hop_header(name.as_str()) && !excluded.iter().any(|x| x == name.as_str())
        })
        .map(|(name, value)| {
            Ok(RelayHeader {
                name: name.to_string(),
                value: value
                    .to_str()
                    .map_err(|error| {
                        TalosError::internal_with_source("Encode product response header.", error)
                    })?
                    .into(),
            })
        })
        .collect::<TalosResult<Vec<_>>>()?;
    connection.outgoing.control(HostToRelay::ResponseHead {
        head: RelayResponseHead {
            stream_id: id,
            status: response.status().as_u16(),
            headers,
            route_registration,
        },
    })?;
    let mut chunks = response.into_body().into_data_stream().peekable();
    while let Some(chunk) = chunks.next().await {
        let mut chunk = chunk.map_err(|error| {
            TalosError::internal_with_source("Read product response body.", error)
        })?;
        while !chunk.is_empty() {
            let sequence = pending.reserve(&connection.cancel).await?;
            // Reuse uniquely owned Bytes allocations. Only combine chunks
            // that are ready now, so a live SSE writer never waits for a batch.
            let mut data = Vec::from(chunk.split_to(chunk.len().min(RELAY_CHUNK_BYTES)));
            for _ in 1..32 {
                if data.len() >= RELAY_CHUNK_BYTES {
                    break;
                }
                let Some(Some(Ok(next))) = std::pin::Pin::new(&mut chunks).peek().now_or_never()
                else {
                    break;
                };
                if next.len() > RELAY_CHUNK_BYTES - data.len() {
                    break;
                }
                data.extend_from_slice(next);
                // peek() has already made this item ready.
                let _ = chunks.next().await;
            }
            connection
                .outgoing
                .send(
                    lane,
                    HostToRelay::Data {
                        stream_id: id,
                        sequence,
                        data,
                    },
                )
                .await?;
        }
    }
    // Keep End behind the response data in the same lane.
    connection
        .outgoing
        .send(lane, HostToRelay::End { stream_id: id })
        .await
}

async fn serve_media(
    connection: Arc<Connection>,
    pending: Arc<Stream>,
    handler: RelayMediaHandler,
    open: RelayMediaOpen,
    receiver: mpsc::Receiver<Chunk>,
) -> TalosResult<()> {
    let id = open.stream_id;
    let bound = RELAY_WINDOW_FRAMES as usize + 1;
    let (inbound_tx, inbound_rx) = mpsc::channel(bound);
    let (outbound_tx, outbound_rx) = mpsc::channel(bound);
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let channel =
        RelayHostMediaChannel::new(outbound_tx, inbound_rx, pending.cancel.clone(), ready_tx);
    let ready_connection = connection.clone();
    let ready_task = async move {
        if ready_rx.await.is_ok() {
            ready_connection
                .outgoing
                .send(
                    RelayLane::Control,
                    HostToRelay::MediaReady { stream_id: id },
                )
                .await?;
        }
        Ok::<(), TalosError>(())
    };
    let outbound_connection = connection.clone();
    let outbound_pending = pending.clone();
    let work = async move {
        tokio::try_join!(
            ready_task,
            handler(open, channel),
            forward_media_outbound(outbound_connection, outbound_pending, id, outbound_rx),
        )
        .map(|((), (), ())| ())
    };
    tokio::pin!(work);
    let inbound = forward_media_inbound(connection, pending, id, receiver, inbound_tx);
    tokio::pin!(inbound);
    let mut inbound_done = false;
    loop {
        tokio::select! {
            result = &mut work => return result,
            result = &mut inbound, if !inbound_done => {
                inbound_done = true;
                result?;
            }
        }
    }
}

async fn forward_media_inbound(
    connection: Arc<Connection>,
    pending: Arc<Stream>,
    id: u64,
    mut receiver: mpsc::Receiver<Chunk>,
    inbound_tx: mpsc::Sender<TalosResult<Bytes>>,
) -> TalosResult<()> {
    while let Some(chunk) = receiver.recv().await {
        match chunk {
            Chunk::Data { sequence, bytes } => {
                let Ok(permit) = inbound_tx.reserve().await else {
                    break;
                };
                let acknowledged = pending.incoming.lock().await.window.consume(sequence)?;
                connection.outgoing.control(HostToRelay::Window {
                    stream_id: id,
                    acknowledged,
                })?;
                permit.send(Ok(bytes));
            }
            Chunk::Failure(error) => {
                let _ = inbound_tx.try_send(Err(error));
                break;
            }
        }
    }
    Ok(())
}

async fn forward_media_outbound(
    connection: Arc<Connection>,
    pending: Arc<Stream>,
    id: u64,
    mut outbound_rx: mpsc::Receiver<Vec<u8>>,
) -> TalosResult<()> {
    while let Some(chunk) = tokio::select! {
        _ = connection.cancel.cancelled() => return Err(state::unavailable()),
        _ = pending.cancel.cancelled() => return Err(state::unavailable()),
        chunk = outbound_rx.recv() => chunk,
    } {
        let mut chunk = Bytes::from(chunk);
        while !chunk.is_empty() {
            let sequence = pending.reserve(&connection.cancel).await?;
            let data = chunk.split_to(chunk.len().min(RELAY_CHUNK_BYTES)).to_vec();
            tokio::select! {
                _ = pending.cancel.cancelled() => return Err(state::unavailable()),
                result = connection.outgoing.send(
                    RelayLane::Media,
                    HostToRelay::Data {
                        stream_id: id,
                        sequence,
                        data,
                    },
                ) => result?,
            }
        }
    }
    tokio::select! {
        _ = pending.cancel.cancelled() => Err(state::unavailable()),
        result = connection.outgoing.send(RelayLane::Media, HostToRelay::End { stream_id: id }) => result,
    }
}
fn hop_header(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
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
