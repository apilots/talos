use crate::{
    state::{self, Chunk, Connection, Stream, StreamGuard},
    RelayServer,
};
use axum::body::Bytes;
use std::{
    sync::{atomic::Ordering, Arc},
    time::Duration,
};
use talos_app_protocol::relay::{
    RelayLane, RelayMediaKind, RelayMediaOpen, RelayRequestIdentity, RelayToHost,
    RELAY_CHUNK_BYTES, RELAY_MAX_STREAMS, RELAY_WINDOW_FRAMES,
};
use talos_auth::Actor;
use talos_error::{ErrorCode, TalosError, TalosResult};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub struct RelayMediaStream {
    pub tx: mpsc::Sender<Vec<u8>>,
    pub rx: mpsc::Receiver<TalosResult<Bytes>>,
    pub cancel: CancellationToken,
    _guard: StreamGuard,
}

impl RelayServer {
    /// Open a bidirectional Remote Desktop Media stream over `RelayLane::Media`.
    pub async fn open_media(
        &self,
        actor: &Actor,
        computer_id: &str,
        media_stream_id: String,
        ticket: String,
        kind: RelayMediaKind,
    ) -> TalosResult<RelayMediaStream> {
        self.inner
            .authority
            .authorize_target(actor, computer_id)
            .await?;
        let connection = self
            .inner
            .connections
            .read()
            .await
            .get(computer_id)
            .cloned()
            .ok_or_else(state::unavailable)?;
        if connection.cancel.is_cancelled() {
            return Err(state::unavailable());
        }
        let principal = self
            .inner
            .authority
            .authenticate_lease(&connection.auth)
            .await?;
        if principal.node_id != computer_id
            || principal.cancellation.is_cancelled()
            || *principal.deadline.borrow() <= tokio::time::Instant::now()
        {
            return Err(state::unavailable());
        }
        if principal.owner_user_id != actor.user_id {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Personal product relay is restricted to its account owner.",
            ));
        }

        let id = self
            .inner
            .next_stream
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                value.checked_add(1)
            })
            .map_err(|_| state::unavailable())?;

        let mut identity = actor.clone();
        identity.access_token = None;
        identity.auth_disabled = false;
        let open = RelayMediaOpen {
            stream_id: id,
            identity: RelayRequestIdentity(identity),
            media_stream_id,
            ticket,
            kind,
        };
        open.validate()?;

        let (pending, ready, mut receiver) = Stream::new_media();
        {
            let mut streams = connection.streams.lock().await;
            if connection.cancel.is_cancelled() {
                return Err(state::unavailable());
            }
            if streams.len() >= RELAY_MAX_STREAMS {
                return Err(TalosError::new(
                    ErrorCode::ServiceUnavailable,
                    "Personal computer product request limit is reached.",
                ));
            }
            streams.insert(id, pending.clone());
        }
        let guard = StreamGuard {
            stream: pending.clone(),
        };
        let cleanup = connection.clone();
        let finished = pending.clone();
        tokio::spawn(async move {
            finished.cancel.cancelled().await;
            cleanup.streams.lock().await.remove(&id);
            let _ = cleanup
                .outgoing
                .control(RelayToHost::Cancel { stream_id: id });
        });

        connection
            .outgoing
            .send(RelayLane::Control, RelayToHost::MediaOpen { open })
            .await?;

        tokio::select! {
            _ = connection.cancel.cancelled() => return Err(state::unavailable()),
            result = tokio::time::timeout(Duration::from_secs(10), ready) => {
                result
                    .map_err(|_| state::unavailable())?
                    .map_err(|_| state::unavailable())??;
            }
        }

        let (tx, outbound_rx) = mpsc::channel::<Vec<u8>>(RELAY_WINDOW_FRAMES as usize + 1);
        let outbound_connection = connection.clone();
        let outbound_stream = pending.clone();
        tokio::spawn(async move {
            if let Err(error) = send_media_outbound(
                outbound_connection.clone(),
                outbound_stream.clone(),
                id,
                outbound_rx,
            )
            .await
            {
                if !outbound_stream.cancel.is_cancelled()
                    && !outbound_connection.cancel.is_cancelled()
                {
                    let _ = outbound_connection.outgoing.control(RelayToHost::Failure {
                        stream_id: id,
                        error: error.to_api_error(),
                    });
                    outbound_stream.fail(error).await;
                }
            }
        });

        let (inbound_tx, rx) =
            mpsc::channel::<TalosResult<Bytes>>(RELAY_WINDOW_FRAMES as usize + 1);
        let inbound_connection = connection;
        let inbound_stream = pending.clone();
        tokio::spawn(async move {
            loop {
                let chunk = tokio::select! {
                    biased;
                    chunk = receiver.recv() => chunk,
                    _ = inbound_stream.cancel.cancelled() => {
                        while let Ok(chunk) = receiver.try_recv() {
                            if let Chunk::Failure(error) = chunk {
                                let _ = inbound_tx.send(Err(error)).await;
                            }
                        }
                        break;
                    }
                };
                let Some(chunk) = chunk else { break };
                match chunk {
                    Chunk::Data { sequence, bytes } => {
                        let delivered = tokio::select! {
                            biased;
                            _ = inbound_stream.cancel.cancelled() => false,
                            result = inbound_tx.send(Ok(bytes)) => result.is_ok(),
                        };
                        if !delivered {
                            while let Ok(pending_chunk) = receiver.try_recv() {
                                if let Chunk::Failure(error) = pending_chunk {
                                    let _ = inbound_tx.try_send(Err(error));
                                }
                            }
                            inbound_stream.cancel.cancel();
                            break;
                        }
                        let result = inbound_stream
                            .incoming
                            .lock()
                            .await
                            .window
                            .consume(sequence)
                            .and_then(|acknowledged| {
                                inbound_connection.outgoing.control(RelayToHost::Window {
                                    stream_id: id,
                                    acknowledged,
                                })
                            });
                        if let Err(error) = result {
                            let _ = inbound_tx.send(Err(error.clone())).await;
                            inbound_stream.fail(error).await;
                            break;
                        }
                    }
                    Chunk::Failure(error) => {
                        let _ = inbound_tx.send(Err(error)).await;
                        break;
                    }
                }
            }
        });

        Ok(RelayMediaStream {
            tx,
            rx,
            cancel: pending.cancel.clone(),
            _guard: guard,
        })
    }
}

async fn send_media_outbound(
    connection: Arc<Connection>,
    stream: Arc<Stream>,
    id: u64,
    mut outbound_rx: mpsc::Receiver<Vec<u8>>,
) -> TalosResult<()> {
    loop {
        let payload = tokio::select! {
            _ = connection.cancel.cancelled() => return Err(state::unavailable()),
            _ = stream.cancel.cancelled() => return Err(state::unavailable()),
            value = outbound_rx.recv() => value,
        };
        let Some(payload) = payload else { break };
        if payload.is_empty() {
            continue;
        }
        if payload.len() <= RELAY_CHUNK_BYTES {
            let sequence = stream.reserve(&connection.cancel).await?;
            tokio::select! {
                _ = stream.cancel.cancelled() => return Err(state::unavailable()),
                result = connection.outgoing.send(
                    RelayLane::Media,
                    RelayToHost::Data {
                        stream_id: id,
                        sequence,
                        data: payload,
                    },
                ) => result?,
            }
        } else {
            for slice in payload.chunks(RELAY_CHUNK_BYTES) {
                let sequence = stream.reserve(&connection.cancel).await?;
                tokio::select! {
                    _ = stream.cancel.cancelled() => return Err(state::unavailable()),
                    result = connection.outgoing.send(
                        RelayLane::Media,
                        RelayToHost::Data {
                            stream_id: id,
                            sequence,
                            data: slice.to_vec(),
                        },
                    ) => result?,
                }
            }
        }
    }
    tokio::select! {
        biased;
        _ = stream.cancel.cancelled() => Err(state::unavailable()),
        result = connection.outgoing.send(RelayLane::Media, RelayToHost::End { stream_id: id }) => result,
    }
}
