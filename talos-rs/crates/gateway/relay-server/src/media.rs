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
    RELAY_CHUNK_BYTES, RELAY_WINDOW_FRAMES,
};
use talos_error::TalosResult;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub struct RelayMediaStream {
    pub tx: mpsc::Sender<Vec<u8>>,
    pub rx: mpsc::Receiver<TalosResult<Bytes>>,
    pub cancel: CancellationToken,
    _guard: StreamGuard,
}

impl RelayServer {
    pub(super) async fn send_media(
        &self,
        connection: Arc<Connection>,
        principal: crate::RelayLeasePrincipal,
        (identity, context): (RelayRequestIdentity, axum::http::Extensions),
        media_stream_id: String,
        ticket: String,
        kind: RelayMediaKind,
    ) -> TalosResult<RelayMediaStream> {
        let id = self
            .inner
            .next_stream
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                value.checked_add(1)
            })
            .map_err(|_| state::unavailable())?;

        let open = RelayMediaOpen {
            stream_id: id,
            identity,
            media_stream_id,
            ticket,
            kind,
        };
        open.validate()?;

        let (pending, ready, mut receiver) = Stream::new_media();
        let guard = connection.admit(id, pending.clone(), &principal).await?;
        connection
            .outgoing
            .send_head(RelayToHost::MediaOpen { open }, || {
                self.validate_dispatch(&connection, &principal, &context)
            })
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
