use crate::{
    state::{self, Chunk, Connection, StreamKind},
    RelayServer,
};
use axum::extract::ws::{Message, WebSocket};
use futures_util::{SinkExt, StreamExt};
use std::{
    future::Future,
    pin::Pin,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
use talos_app_protocol::relay::{
    HostToRelay, RelayLane, RelayToHost, RELAY_MAX_FRAME_BYTES, RELAY_VERSION,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use tokio::sync::mpsc::error::TrySendError;
use tokio_util::sync::CancellationToken;

impl RelayServer {
    pub(crate) async fn connected(
        &self,
        mut socket: WebSocket,
        shutdown: CancellationToken,
        compact_offered: bool,
    ) -> TalosResult<()> {
        let hello = match tokio::time::timeout(Duration::from_secs(10), socket.recv()).await {
            Ok(Some(Ok(message))) => message,
            Ok(Some(Err(error))) => {
                return Err(TalosError::internal_with_source(
                    "Read product relay authentication.",
                    error,
                ));
            }
            Ok(None) => return Err(state::unavailable()),
            Err(_) => {
                let err = invalid("Product relay authentication timed out.");
                send_handshake_error(&mut socket, &err).await;
                return Err(err);
            }
        };
        // A binary JSON Hello confirms the Host also received the upgrade
        // response header. A proxy stripping either header leaves both on JSON.
        let compact = compact_offered && matches!(&hello, Message::Binary(_));
        let hello_frame = match decode(hello, false) {
            Ok(Some(frame)) => frame,
            Ok(None) => {
                let err = invalid("Product relay authentication is required.");
                send_handshake_error(&mut socket, &err).await;
                return Err(err);
            }
            Err(err) => {
                send_handshake_error(&mut socket, &err).await;
                return Err(err);
            }
        };
        let HostToRelay::Hello { version, auth, .. } = hello_frame else {
            let err = invalid("Product relay authentication is required.");
            send_handshake_error(&mut socket, &err).await;
            return Err(err);
        };
        if version != RELAY_VERSION {
            let err = invalid("Unsupported product relay version.");
            send_handshake_error(&mut socket, &err).await;
            return Err(err);
        }
        let guard = self.inner.authority.lock_lifecycle(&auth.node_id).await;
        let principal = self.inner.authority.revalidate_connection(&auth).await?;
        let lifetime = principal.cancellation;
        let mut deadline_rx = principal.deadline;
        if *deadline_rx.borrow_and_update() <= tokio::time::Instant::now() {
            return Err(TalosError::new(
                ErrorCode::ResourceExpired,
                "Product relay lease has expired.",
            ));
        }
        let (connection, receivers) = Connection::new(auth);
        let previous = {
            let mut connections = self.inner.connections.write().await;
            let previous = connections.insert(connection.auth.node_id.clone(), connection.clone());
            self.inner
                .presence
                .mark_connected(&connection.auth.node_id, connection.id);
            previous
        };
        if let Some(previous) = previous {
            previous.cancel.cancel();
        }
        drop(guard);
        connection
            .outgoing
            .send(
                RelayLane::Control,
                RelayToHost::Ready {
                    version: RELAY_VERSION,
                },
            )
            .await?;
        let (mut sink, mut source) = socket.split();
        let received_pong = AtomicU64::new(0);
        let pong_ready = tokio::sync::Notify::new();
        let writer = async {
            let mut receivers = receivers;
            let mut position = 0;
            let mut nonce = 0_u64;
            let mut pending_probe = None;
            let mut interval = tokio::time::interval_at(
                tokio::time::Instant::now() + Duration::from_secs(15),
                Duration::from_secs(15),
            );
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                let deadline =
                    pending_probe.map_or_else(tokio::time::Instant::now, |(_, deadline)| deadline);
                let frame = tokio::select! {
                    biased;
                    _=pong_ready.notified()=>{if pending_probe.is_some_and(|(nonce,_)|received_pong.load(Ordering::Acquire)==nonce){pending_probe=None;}continue;},
                    _=tokio::time::sleep_until(deadline),if pending_probe.is_some()=>return Err(TalosError::new(ErrorCode::Timeout,"Product relay liveness timed out.")),
                    _=interval.tick(),if pending_probe.is_none()=>{
                        nonce=nonce.checked_add(1).ok_or_else(state::unavailable)?;
                        tokio::time::timeout(Duration::from_secs(30),sink.send(Message::Ping(nonce.to_be_bytes().to_vec()))).await.map_err(|error|TalosError::from_source(ErrorCode::Timeout,"Product relay write timed out.",error))?.map_err(|error|TalosError::internal_with_source("Probe product relay liveness.",error))?;
                        pending_probe=Some((nonce,tokio::time::Instant::now()+Duration::from_secs(30)));continue;
                    },
                    frame=receivers.next(&mut position)=>frame.ok_or_else(state::unavailable)?,
                };
                // Flush immediately when no other frame is ready. A bounded
                // drain prevents bulk traffic from delaying liveness checks.
                tokio::time::timeout(Duration::from_secs(30), async {
                    let mut current = frame;
                    let mut remaining = 64usize * 1024;
                    for index in 0..8 {
                        let (message, size) = if let Some(bytes) =
                            compact.then(|| current.compact_bytes()).flatten()
                        {
                            let size = bytes.len();
                            (Message::Binary(bytes), size)
                        } else {
                            let bytes = serde_json::to_string(&current).map_err(|error| {
                                TalosError::internal_with_source(
                                    "Encode product relay frame.",
                                    error,
                                )
                            })?;
                            if bytes.len() > RELAY_MAX_FRAME_BYTES {
                                return Err(invalid(
                                    "Product relay frame exceeds the transport limit.",
                                ));
                            }

                            let size = bytes.len();
                            (Message::Text(bytes), size)
                        };
                        remaining = remaining.saturating_sub(size);
                        sink.feed(message).await.map_err(|error| {
                            TalosError::internal_with_source("Write product relay frame.", error)
                        })?;
                        if index == 7 || remaining == 0 {
                            break;
                        }
                        let Some(next) = receivers.try_next(&mut position) else {
                            break;
                        };
                        current = next;
                    }
                    sink.flush().await.map_err(|error| {
                        TalosError::internal_with_source("Write product relay frame.", error)
                    })?;
                    Ok::<_, TalosError>(())
                })
                .await
                .map_err(|error| {
                    TalosError::from_source(
                        ErrorCode::Timeout,
                        "Product relay write timed out.",
                        error,
                    )
                })??;
            }
        };
        let reader = async {
            while let Some(frame) = source.next().await {
                let frame = frame.map_err(|error| {
                    TalosError::internal_with_source("Read product relay frame.", error)
                })?;
                if let Message::Pong(bytes) = &frame {
                    if let Ok(bytes) = <[u8; 8]>::try_from(bytes.as_slice()) {
                        received_pong.store(u64::from_be_bytes(bytes), Ordering::Release);
                        pong_ready.notify_one();
                    }
                }
                if let Message::Close(_) = frame {
                    return Ok(());
                }
                if let Some(frame) = decode(frame, compact)? {
                    dispatch(&connection, frame).await?;
                }
            }
            Ok(())
        };
        let fallback_interval = self.validation_interval;
        let validity = async {
            let mut fallback = tokio::time::interval_at(
                tokio::time::Instant::now() + fallback_interval,
                fallback_interval,
            );
            fallback.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut current_deadline = *deadline_rx.borrow_and_update();
            let sleep = tokio::time::sleep_until(current_deadline);
            tokio::pin!(sleep);
            let mut revalidating: Option<
                Pin<
                    Box<
                        dyn Future<Output = TalosResult<crate::authority::RelayLeasePrincipal>>
                            + Send
                            + '_,
                    >,
                >,
            > = None;
            loop {
                tokio::select! {
                    biased;
                    changed = deadline_rx.changed() => {
                        match changed {
                            Ok(()) => {
                                let next_deadline = *deadline_rx.borrow_and_update();
                                if next_deadline != current_deadline {
                                    current_deadline = next_deadline;
                                    sleep.as_mut().reset(current_deadline);
                                }
                            }
                            Err(_) => return Ok(()),
                        }
                    }
                    () = &mut sleep => {
                        // Recheck the watch value before expiring so a renewal committed
                        // just as the timer fired keeps the connection alive.
                        let latest_deadline = *deadline_rx.borrow_and_update();
                        if latest_deadline > tokio::time::Instant::now() {
                            current_deadline = latest_deadline;
                            sleep.as_mut().reset(current_deadline);
                            continue;
                        }
                        return Err(TalosError::new(
                            ErrorCode::ResourceExpired,
                            "Product relay lease has expired.",
                        ));
                    }
                    result = async {
                        match revalidating.as_mut() {
                            Some(fut) => fut.await,
                            None => std::future::pending().await,
                        }
                    }, if revalidating.is_some() => {
                        revalidating = None;
                        let principal = result?;
                        let next_deadline = *principal.deadline.borrow();
                        if next_deadline <= tokio::time::Instant::now() {
                            return Err(TalosError::new(
                                ErrorCode::ResourceExpired,
                                "Product relay lease has expired.",
                            ));
                        }
                        let latest_deadline = *deadline_rx.borrow_and_update();
                        let effective = next_deadline.max(latest_deadline);
                        if effective != current_deadline {
                            current_deadline = effective;
                            sleep.as_mut().reset(current_deadline);
                        }
                    }
                    _ = fallback.tick(), if revalidating.is_none() => {
                        revalidating = Some(Box::pin(
                            self.inner.authority.revalidate_connection(&connection.auth),
                        ));
                    }
                }
            }
        };
        let result = tokio::select! {
            _=shutdown.cancelled()=>Ok(()),
            _=lifetime.cancelled()=>Ok(()),
            _=connection.cancel.cancelled()=>Ok(()),
            r=writer=>r,r=reader=>r,r=validity=>r,
        };
        {
            let mut current = self.inner.connections.write().await;
            if current
                .get(&connection.auth.node_id)
                .is_some_and(|entry| entry.id == connection.id)
            {
                current.remove(&connection.auth.node_id);
            }
            self.inner
                .presence
                .mark_disconnected(&connection.auth.node_id, connection.id);
        }
        connection.fail_all().await;
        result
    }
}
fn decode(message: Message, compact: bool) -> TalosResult<Option<HostToRelay>> {
    let bytes = match message {
        Message::Text(value) => value.into_bytes(),
        Message::Binary(value) if compact => return HostToRelay::from_compact(&value).map(Some),
        Message::Binary(value) => value,
        Message::Ping(_) | Message::Pong(_) | Message::Close(_) => return Ok(None),
    };
    if bytes.len() > RELAY_MAX_FRAME_BYTES {
        return Err(invalid("Product relay frame exceeds the transport limit."));
    }
    let frame: HostToRelay = serde_json::from_slice(&bytes).map_err(|error| {
        TalosError::from_source(
            ErrorCode::InvalidRequest,
            "Invalid product relay frame.",
            error,
        )
    })?;
    frame.validate()?;
    Ok(Some(frame))
}
async fn dispatch(connection: &Connection, frame: HostToRelay) -> TalosResult<()> {
    let id = match &frame {
        HostToRelay::Hello { .. } => {
            return Err(invalid("Product relay authentication cannot be repeated."))
        }
        HostToRelay::ResponseHead { head } => head.stream_id,
        HostToRelay::MediaReady { stream_id }
        | HostToRelay::Data { stream_id, .. }
        | HostToRelay::End { stream_id }
        | HostToRelay::Window { stream_id, .. }
        | HostToRelay::Cancel { stream_id }
        | HostToRelay::Failure { stream_id, .. } => *stream_id,
    };
    let Some(stream) = connection
        .streams
        .lock()
        .expect("relay streams lock")
        .get(&id)
        .cloned()
    else {
        return Ok(());
    };
    let result = async {
        match frame {
            HostToRelay::Hello { .. } => unreachable!("authentication was rejected above"),
            HostToRelay::ResponseHead { head } => {
                if stream.kind != StreamKind::Http {
                    return Err(invalid(
                        "Product relay response head is only valid for HTTP streams.",
                    ));
                }
                head.validate()?;
                if head.status < 200 {
                    return Err(invalid(
                        "HTTP upgrades and provisional responses are not product body streams.",
                    ));
                }
                let sender = stream
                    .head
                    .lock()
                    .await
                    .take()
                    .ok_or_else(|| invalid("Product relay response head was repeated."))?;
                stream.started.store(true, Ordering::Release);
                // The HTTP caller may have closed between dispatch and delivery.
                if sender.send(Ok(head)).is_err() {
                    stream.cancel.cancel();
                }
                Ok(())
            }
            HostToRelay::MediaReady { .. } => {
                if stream.kind != StreamKind::Media {
                    return Err(invalid(
                        "Product relay media ready is only valid for media streams.",
                    ));
                }
                let sender = stream
                    .media_ready
                    .lock()
                    .await
                    .take()
                    .ok_or_else(|| invalid("Product relay media ready was repeated."))?;
                stream.started.store(true, Ordering::Release);
                if sender.send(Ok(())).is_err() {
                    stream.cancel.cancel();
                }
                Ok(())
            }
            HostToRelay::Data { sequence, data, .. } => {
                if !stream.started() {
                    return Err(invalid(
                        "Product relay data arrived before stream became ready.",
                    ));
                }
                let mut incoming = stream.incoming.lock().await;
                incoming.window.receive(sequence)?;
                let sender = incoming
                    .sender
                    .as_ref()
                    .ok_or_else(|| invalid("Product relay data arrived after end of stream."))?;
                match sender.try_send(Chunk::Data {
                    sequence,
                    bytes: data.into(),
                }) {
                    Ok(()) => {}
                    // A disconnected response reader only cancels its own upload.
                    // The stream owner sends Cancel and removes the stream.
                    Err(TrySendError::Closed(_)) => stream.cancel.cancel(),
                    Err(TrySendError::Full(_)) => {
                        return Err(invalid(
                            "Product relay stream exceeded its bounded receive queue.",
                        ))
                    }
                }
                Ok(())
            }
            HostToRelay::Window { acknowledged, .. } => {
                stream.outgoing.lock().await.acknowledge(acknowledged)?;
                stream.credit.notify_one();
                Ok(())
            }
            HostToRelay::End { .. } => {
                if !stream.started() {
                    return Err(invalid("Product relay stream ended before becoming ready."));
                }
                stream.response_ended.store(true, Ordering::Release);
                stream.incoming.lock().await.sender.take();
                Ok(())
            }
            HostToRelay::Cancel { .. } => {
                stream
                    .fail(TalosError::new(
                        ErrorCode::Cancelled,
                        "Personal product request was cancelled.",
                    ))
                    .await;
                Ok(())
            }
            HostToRelay::Failure { error, .. } => {
                stream.fail(error.into()).await;
                Ok(())
            }
        }
    }
    .await;
    if let Err(error) = result {
        let public = error.to_api_error();
        stream.fail(error).await;
        connection.outgoing.control(RelayToHost::Failure {
            stream_id: id,
            error: public,
        })?;
    }
    Ok(())
}
fn invalid(message: &'static str) -> TalosError {
    TalosError::new(ErrorCode::InvalidRequest, message)
}

async fn send_handshake_error(socket: &mut WebSocket, error: &TalosError) {
    if let Ok(payload) = serde_json::to_string(&RelayToHost::Error {
        error: error.to_api_error(),
    }) {
        let _ =
            tokio::time::timeout(Duration::from_secs(2), socket.send(Message::Text(payload))).await;
    }
    let _ = tokio::time::timeout(Duration::from_millis(250), socket.close()).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn closed_response_reader_cancels_only_that_stream_without_protocol_failure() {
        let (connection, mut receivers) = Connection::new(talos_types::ConnectionAuth {
            node_id: "host".into(),
            token: "lease".into(),
        });
        let (closed, _reply, body) = state::Stream::new();
        let (live, _reply2, mut sibling) = state::Stream::new();
        drop(body);
        for (stream_id, stream) in [(1, closed.clone()), (2, live.clone())] {
            stream.started.store(true, Ordering::Release);
            connection
                .streams
                .lock()
                .expect("relay streams lock")
                .insert(stream_id, stream);
            dispatch(
                &connection,
                HostToRelay::Data {
                    stream_id,
                    sequence: 1,
                    data: vec![1],
                },
            )
            .await
            .unwrap();
        }
        assert!(closed.cancel.is_cancelled());
        assert!(!live.cancel.is_cancelled());
        assert!(matches!(
            sibling.recv().await,
            Some(Chunk::Data { sequence: 1, .. })
        ));
        assert!(receivers.try_next(&mut 0).is_none());
        dispatch(
            &connection,
            HostToRelay::Data {
                stream_id: 2,
                sequence: 1,
                data: vec![1],
            },
        )
        .await
        .unwrap();
        assert!(live.cancel.is_cancelled());
        assert!(
            matches!(receivers.next(&mut 0).await, Some(RelayToHost::Failure { stream_id:2, error }) if error.code == ErrorCode::InvalidRequest)
        );
        assert!(!connection.cancel.is_cancelled());
    }
}
