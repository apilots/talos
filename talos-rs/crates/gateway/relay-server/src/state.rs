use axum::body::Bytes;
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
use talos_app_protocol::relay::{
    ReceiveWindow, RelayLane, RelayResponseHead, RelayToHost, SendWindow, RELAY_MAX_STREAMS,
    RELAY_WINDOW_FRAMES,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::ConnectionAuth;
use tokio::sync::{mpsc, oneshot, Mutex, Notify, Semaphore};
use tokio_util::sync::CancellationToken;

pub(crate) enum Chunk {
    Data { sequence: u64, bytes: Bytes },
    Failure(TalosError),
}
pub(crate) struct Incoming {
    pub(crate) window: ReceiveWindow,
    pub(crate) sender: Option<mpsc::Sender<Chunk>>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StreamKind {
    Http,
    Media,
}
pub(crate) struct Stream {
    pub(crate) kind: StreamKind,
    pub(crate) head: Mutex<Option<oneshot::Sender<TalosResult<RelayResponseHead>>>>,
    pub(crate) media_ready: Mutex<Option<oneshot::Sender<TalosResult<()>>>>,
    pub(crate) incoming: Mutex<Incoming>,
    pub(crate) outgoing: Mutex<SendWindow>,
    pub(crate) credit: Notify,
    pub(crate) cancel: CancellationToken,
    pub(crate) started: AtomicBool,
    pub(crate) response_ended: AtomicBool,
}
impl Stream {
    pub(crate) fn new() -> (
        Arc<Self>,
        oneshot::Receiver<TalosResult<RelayResponseHead>>,
        mpsc::Receiver<Chunk>,
    ) {
        let (head_tx, head_rx) = oneshot::channel();
        let (sender, body) = mpsc::channel(RELAY_WINDOW_FRAMES as usize + 1);
        (
            Arc::new(Self {
                kind: StreamKind::Http,
                head: Mutex::new(Some(head_tx)),
                media_ready: Mutex::new(None),
                incoming: Mutex::new(Incoming {
                    window: Default::default(),
                    sender: Some(sender),
                }),
                outgoing: Mutex::new(Default::default()),
                credit: Notify::new(),
                cancel: CancellationToken::new(),
                started: AtomicBool::new(false),
                response_ended: AtomicBool::new(false),
            }),
            head_rx,
            body,
        )
    }
    pub(crate) fn new_media() -> (
        Arc<Self>,
        oneshot::Receiver<TalosResult<()>>,
        mpsc::Receiver<Chunk>,
    ) {
        let (ready_tx, ready_rx) = oneshot::channel();
        let (sender, body) = mpsc::channel(RELAY_WINDOW_FRAMES as usize + 1);
        (
            Arc::new(Self {
                kind: StreamKind::Media,
                head: Mutex::new(None),
                media_ready: Mutex::new(Some(ready_tx)),
                incoming: Mutex::new(Incoming {
                    window: Default::default(),
                    sender: Some(sender),
                }),
                outgoing: Mutex::new(Default::default()),
                credit: Notify::new(),
                cancel: CancellationToken::new(),
                started: AtomicBool::new(false),
                response_ended: AtomicBool::new(false),
            }),
            ready_rx,
            body,
        )
    }
    pub(crate) async fn fail(&self, error: TalosError) {
        if let Some(sender) = self.head.lock().await.take() {
            let _ = sender.send(Err(error.clone()));
        }
        if let Some(sender) = self.media_ready.lock().await.take() {
            let _ = sender.send(Err(error.clone()));
        }
        if let Some(sender) = self.incoming.lock().await.sender.take() {
            let _ = sender.try_send(Chunk::Failure(error));
        }
        self.cancel.cancel();
        self.credit.notify_waiters();
    }
    pub(crate) async fn reserve(&self, connection: &CancellationToken) -> TalosResult<u64> {
        loop {
            let notified = self.credit.notified();
            if self.cancel.is_cancelled() || connection.is_cancelled() {
                return Err(unavailable());
            }
            if let Some(sequence) = self.outgoing.lock().await.reserve() {
                return Ok(sequence);
            }
            tokio::select! {_=connection.cancelled()=>return Err(unavailable()),_=self.cancel.cancelled()=>return Err(unavailable()),_=notified=>{}}
        }
    }
    pub(crate) fn started(&self) -> bool {
        self.started.load(Ordering::Acquire)
    }
}

// Cap queued file payload independently of frame count. Dropping a
// queued message releases its budget even when the writer disconnects.
const FILE_QUEUE_BYTES: usize = 4 * talos_app_protocol::relay::RELAY_CHUNK_BYTES;
struct Queued {
    frame: RelayToHost,
    _budget: Option<tokio::sync::OwnedSemaphorePermit>,
}

#[derive(Clone)]
pub(crate) struct Outbox {
    senders: [mpsc::Sender<Queued>; 4],
    file_budget: Arc<tokio::sync::Semaphore>,
    cancel: CancellationToken,
}
pub(crate) struct Receivers {
    deferred: Option<RelayToHost>,
    lanes: [mpsc::Receiver<Queued>; 4],
}
impl Outbox {
    pub(crate) fn new(cancel: CancellationToken) -> (Self, Receivers) {
        let (c, cr) = mpsc::channel(1024);
        let (i, ir) = mpsc::channel(32);
        let (f, fr) = mpsc::channel(32);
        let (m, mr) = mpsc::channel(32);
        (
            Self {
                senders: [c, i, f, m],
                file_budget: Arc::new(tokio::sync::Semaphore::new(FILE_QUEUE_BYTES)),
                cancel,
            },
            Receivers {
                deferred: None,
                lanes: [cr, ir, fr, mr],
            },
        )
    }
    /// Reserve first so a blocked writer cannot outlive admission checks.
    pub(crate) async fn send_head(
        &self,
        frame: RelayToHost,
        validate: impl FnOnce() -> TalosResult<()>,
    ) -> TalosResult<()> {
        frame.validate()?;
        let slot = tokio::select! {
            biased;
            _ = self.cancel.cancelled() => return Err(unavailable()),
            result = self.senders[RelayLane::Control.index()].reserve() => result.map_err(|_| unavailable())?,
        };
        validate()?;
        slot.send(Queued {
            frame,
            _budget: None,
        });
        Ok(())
    }

    pub(crate) async fn send(&self, lane: RelayLane, frame: RelayToHost) -> TalosResult<()> {
        frame.validate()?;
        let sender = &self.senders[lane.index()];
        let budget = if let (RelayLane::File, RelayToHost::Data { data, .. }) = (lane, &frame) {
            tokio::select! {
                _ = self.cancel.cancelled() => return Err(unavailable()),
                _ = sender.closed() => return Err(unavailable()),
                permit = self.file_budget.clone().acquire_many_owned(data.len() as u32) =>
                    Some(permit.map_err(|_| unavailable())?),
            }
        } else {
            None
        };
        let queued = Queued {
            frame,
            _budget: budget,
        };
        tokio::select! {
            _ = self.cancel.cancelled() => Err(unavailable()),
            result = sender.send(queued) => result.map_err(|_| unavailable()),
        }
    }
    pub(crate) fn control(&self, frame: RelayToHost) -> TalosResult<()> {
        frame.validate()?;
        self.senders[0]
            .try_send(Queued {
                frame,
                _budget: None,
            })
            .map_err(|_| {
                self.cancel.cancel();
                unavailable()
            })
    }
}
impl Receivers {
    pub(crate) fn try_next(&mut self, position: &mut usize) -> Option<RelayToHost> {
        if let Ok(Queued { frame, .. }) = self.lanes[0].try_recv() {
            return Some(frame);
        }
        if let Some(frame) = self.deferred.take() {
            return Some(frame);
        }
        for _ in 0..3 {
            *position = (*position % 3) + 1;
            if let Ok(Queued { frame, .. }) = self.lanes[*position].try_recv() {
                return Some(self.order_data(frame));
            }
        }
        None
    }

    pub(crate) async fn next(&mut self, position: &mut usize) -> Option<RelayToHost> {
        if let Some(frame) = self.try_next(position) {
            return Some(frame);
        }
        let [control, interactive, file, media] = &mut self.lanes;
        let frame = tokio::select! {
            biased;
            x = control.recv() => return x.map(|queued| queued.frame),
            x = interactive.recv() => x?,
            x = file.recv() => x?,
            x = media.recv() => x?,
        };
        Some(self.order_data(frame.frame))
    }

    // A producer can publish a head and its body between the control poll and
    // the data poll. After receiving data, the earlier head is observable.
    // Hold at most one frame while draining control in order, including cancel.
    pub(super) fn order_data(&mut self, frame: RelayToHost) -> RelayToHost {
        if let Ok(Queued { frame: control, .. }) = self.lanes[0].try_recv() {
            self.deferred = Some(frame);
            return control;
        }
        frame
    }
}

pub(crate) struct Connection {
    pub(crate) id: uuid::Uuid,
    pub(crate) auth: ConnectionAuth,
    pub(crate) streams: std::sync::Mutex<HashMap<u64, Arc<Stream>>>,
    slots: Arc<Semaphore>,
    waiting: Semaphore,
    pub(crate) outgoing: Outbox,
    pub(crate) cancel: CancellationToken,
}
impl Connection {
    pub(crate) fn new(auth: ConnectionAuth) -> (Arc<Self>, Receivers) {
        let cancel = CancellationToken::new();
        let (outgoing, receivers) = Outbox::new(cancel.clone());
        (
            Arc::new(Self {
                id: uuid::Uuid::new_v4(),
                auth,
                streams: Default::default(),
                slots: Arc::new(Semaphore::new(RELAY_MAX_STREAMS)),
                waiting: Semaphore::new(RELAY_MAX_STREAMS),
                outgoing,
                cancel,
            }),
            receivers,
        )
    }
    // Bound both active streams and queued HTTP requests to one window per
    // connection. Media handshakes keep their existing fail-fast behavior.
    pub(crate) async fn admit(
        self: &Arc<Self>,
        id: u64,
        stream: Arc<Stream>,
        principal: &crate::RelayLeasePrincipal,
    ) -> TalosResult<StreamGuard> {
        let slot = match self.slots.clone().try_acquire_owned() {
            Ok(slot) => slot,
            Err(_) if stream.kind == StreamKind::Media => return Err(overloaded()),
            Err(_) => {
                let _waiting = self.waiting.try_acquire().map_err(|_| overloaded())?;
                tokio::select! {
                    _ = self.cancel.cancelled() => return Err(unavailable()),
                    _ = principal.cancellation.cancelled() => return Err(unavailable()),
                    result = tokio::time::timeout(std::time::Duration::from_millis(50), self.slots.clone().acquire_owned()) =>
                        result.map_err(|_| overloaded())?.map_err(|_| unavailable())?,
                }
            }
        };
        {
            let mut streams = self.streams.lock().expect("relay streams lock");
            if self.cancel.is_cancelled()
                || principal.cancellation.is_cancelled()
                || *principal.deadline.borrow() <= tokio::time::Instant::now()
            {
                return Err(unavailable());
            }
            streams.insert(id, stream.clone());
        }
        let cleanup = StreamSlot {
            connection: self.clone(),
            id,
            _permit: slot,
        };
        // Media exposes a cancellation handle independently of the HTTP body.
        // Keep its existing eager cancellation even when the handle is retained.
        let cleanup = if stream.kind == StreamKind::Media {
            let finished = stream.cancel.clone();
            tokio::spawn(async move {
                finished.cancelled().await;
                drop(cleanup);
            });
            None
        } else {
            Some(cleanup)
        };
        Ok(StreamGuard {
            stream,
            _cleanup: cleanup,
        })
    }

    pub(crate) async fn fail_all(&self) {
        self.cancel.cancel();
        let streams = std::mem::take(&mut *self.streams.lock().expect("relay streams lock"));
        for stream in streams.into_values() {
            stream.fail(unavailable()).await;
        }
    }
}
fn overloaded() -> TalosError {
    TalosError::new(
        ErrorCode::ServiceUnavailable,
        "Personal computer product request limit is reached.",
    )
}

pub(crate) fn unavailable() -> TalosError {
    TalosError::new(
        ErrorCode::ServiceUnavailable,
        "Personal computer product connection is unavailable.",
    )
}

pub(crate) fn cancelled() -> TalosError {
    TalosError::new(
        ErrorCode::Cancelled,
        "Personal product request was cancelled.",
    )
}

// No stream-table critical section awaits I/O. Release the permit only
// after detaching the old id and publishing cancellation to the writer.
struct StreamSlot {
    connection: Arc<Connection>,
    id: u64,
    _permit: tokio::sync::OwnedSemaphorePermit,
}
impl Drop for StreamSlot {
    fn drop(&mut self) {
        let removed = self
            .connection
            .streams
            .lock()
            .expect("relay streams lock")
            .remove(&self.id);
        // End for HTTP means the Host has finished serving this request.
        // A media End is only a half-close and still requires cancellation.
        if removed
            .is_some_and(|s| s.kind == StreamKind::Http && s.response_ended.load(Ordering::Acquire))
        {
            return;
        }
        let _ = self
            .connection
            .outgoing
            .control(RelayToHost::Cancel { stream_id: self.id });
    }
}

pub(crate) struct StreamGuard {
    _cleanup: Option<StreamSlot>,
    pub(crate) stream: Arc<Stream>,
}
impl StreamGuard {
    pub(crate) fn watch(&mut self, lifetime: &crate::RelayStreamLifetime) {
        let Some(cleanup) = self._cleanup.take() else {
            return;
        };
        let stream = self.stream.clone();
        let ended = (lifetime.0)();
        // Body polling can stop indefinitely if the client stops reading.
        // Keep the slot independently cancellable until either side closes.
        tokio::spawn(async move {
            let expired = tokio::select! {
                biased;
                () = stream.cancel.cancelled() => false,
                () = ended => true,
            };
            drop(cleanup);
            if expired {
                stream.fail(cancelled()).await;
            }
        });
    }
}
impl Drop for StreamGuard {
    fn drop(&mut self) {
        self.stream.cancel.cancel();
    }
}
