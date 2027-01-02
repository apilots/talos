use axum::body::Bytes;
use std::{collections::HashMap, sync::Arc};
use talos_app_protocol::relay::{
    HostToRelay, ReceiveWindow, RelayLane, SendWindow, RELAY_WINDOW_FRAMES,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use tokio::sync::{mpsc, Mutex, Notify};
use tokio_util::sync::CancellationToken;

pub(super) enum Chunk {
    Data { sequence: u64, bytes: Bytes },
    Failure(TalosError),
}
pub(super) struct Incoming {
    pub(super) window: ReceiveWindow,
    pub(super) sender: Option<mpsc::Sender<Chunk>>,
}
pub(super) struct Stream {
    pub(super) incoming: Mutex<Incoming>,
    pub(super) outgoing: Mutex<SendWindow>,
    pub(super) credit: Notify,
    pub(super) cancel: CancellationToken,
}
impl Stream {
    pub(super) fn new() -> (Arc<Self>, mpsc::Receiver<Chunk>) {
        let (sender, body) = mpsc::channel(RELAY_WINDOW_FRAMES as usize + 1);
        (
            Arc::new(Self {
                incoming: Mutex::new(Incoming {
                    window: Default::default(),
                    sender: Some(sender),
                }),
                outgoing: Mutex::new(Default::default()),
                credit: Notify::new(),
                cancel: CancellationToken::new(),
            }),
            body,
        )
    }
    pub(super) async fn fail(&self, error: TalosError) {
        if let Some(sender) = self.incoming.lock().await.sender.take() {
            let _ = sender.try_send(Chunk::Failure(error));
        }
        self.cancel.cancel();
        self.credit.notify_waiters();
    }
    pub(super) async fn reserve(&self, connection: &CancellationToken) -> TalosResult<u64> {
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
}

// Cap queued file payload independently of frame count. Dropping a
// queued message releases its budget even when the writer disconnects.
const FILE_QUEUE_BYTES: usize = 4 * talos_app_protocol::relay::RELAY_CHUNK_BYTES;
struct Queued {
    frame: HostToRelay,
    _budget: Option<tokio::sync::OwnedSemaphorePermit>,
}

#[derive(Clone)]
pub(super) struct Outbox {
    senders: [mpsc::Sender<Queued>; 4],
    file_budget: Arc<tokio::sync::Semaphore>,
    pub(super) flight: Arc<super::flight::Flight>,
    cancel: CancellationToken,
}
pub struct Receivers {
    deferred: Option<HostToRelay>,
    position: usize,
    lanes: [mpsc::Receiver<Queued>; 4],
}
impl Outbox {
    pub(super) fn new(cancel: CancellationToken) -> (Self, Receivers) {
        let (c, cr) = mpsc::channel(1024);
        let (i, ir) = mpsc::channel(32);
        let (f, fr) = mpsc::channel(32);
        let (m, mr) = mpsc::channel(32);
        (
            Self {
                senders: [c, i, f, m],
                flight: Arc::default(),
                file_budget: Arc::new(tokio::sync::Semaphore::new(FILE_QUEUE_BYTES)),
                cancel,
            },
            Receivers {
                deferred: None,
                position: 0,
                lanes: [cr, ir, fr, mr],
            },
        )
    }
    pub(super) async fn send(&self, lane: RelayLane, frame: HostToRelay) -> TalosResult<()> {
        frame.validate()?;
        let sender = &self.senders[lane.index()];
        let budget = if let (RelayLane::File, HostToRelay::Data { data, .. }) = (lane, &frame) {
            tokio::select! {
                _ = self.cancel.cancelled() => return Err(unavailable()),
                _ = sender.closed() => return Err(unavailable()),
                permit = self.file_budget.clone().acquire_many_owned(data.len() as u32) =>
                    Some(permit.map_err(|_| unavailable())?),
            }
        } else {
            None
        };
        let flight = if let Some(size) = super::flight::charge(&frame) {
            tokio::select! {
                _ = self.cancel.cancelled() => return Err(unavailable()),
                _ = sender.closed() => return Err(unavailable()),
                permit = self.flight.reserve(size) => permit,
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
            result = sender.send(queued) => {
                result.map_err(|_| unavailable())?;
                // Only a published frame's credit transfers to the writer.
                if let Some(permit) = flight {
                    permit.forget();
                }
                Ok(())
            }
        }
    }
    pub(super) fn control(&self, frame: HostToRelay) -> TalosResult<()> {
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
    /// Take an already queued frame without waiting for a new one.
    pub fn try_recv(&mut self) -> Option<HostToRelay> {
        if let Ok(Queued { frame, .. }) = self.lanes[0].try_recv() {
            return Some(frame);
        }
        if let Some(frame) = self.deferred.take() {
            return Some(frame);
        }
        for _ in 0..3 {
            self.position = (self.position % 3) + 1;
            if let Ok(Queued { frame, .. }) = self.lanes[self.position].try_recv() {
                return Some(self.order_data(frame));
            }
        }
        None
    }

    pub async fn recv(&mut self) -> Option<HostToRelay> {
        if let Some(frame) = self.try_recv() {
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
    pub(super) fn order_data(&mut self, frame: HostToRelay) -> HostToRelay {
        if let Ok(Queued { frame: control, .. }) = self.lanes[0].try_recv() {
            self.deferred = Some(frame);
            return control;
        }
        frame
    }
}

pub struct Connection {
    router: axum::Router,
    media: Option<super::RelayMediaHandler>,
    pub(super) node_id: String,
    pub(super) owner_user_id: String,
    pub(super) streams: Mutex<HashMap<u64, Arc<Stream>>>,
    pub(super) outgoing: Outbox,
    pub(super) cancel: CancellationToken,
}
impl Connection {
    pub fn new(
        owner_user_id: String,
        node_id: String,
        router: axum::Router,
        media: Option<super::RelayMediaHandler>,
    ) -> (Arc<Self>, Receivers) {
        let cancel = CancellationToken::new();
        let (outgoing, receivers) = Outbox::new(cancel.clone());
        (
            Arc::new(Self {
                router,
                media,
                node_id,
                owner_user_id,
                streams: Default::default(),
                outgoing,
                cancel,
            }),
            receivers,
        )
    }
    pub(super) async fn admit(&self, id: u64) -> TalosResult<(Arc<Stream>, mpsc::Receiver<Chunk>)> {
        let (pending, receiver) = Stream::new();
        let mut streams = self.streams.lock().await;
        if streams.len() >= talos_app_protocol::relay::RELAY_MAX_STREAMS
            || streams.contains_key(&id)
        {
            return Err(super::invalid("Product relay stream admission is invalid."));
        }
        streams.insert(id, pending.clone());
        Ok((pending, receiver))
    }
    pub(super) async fn detach(&self, id: u64, stream: &Arc<Stream>) {
        let mut streams = self.streams.lock().await;
        if streams
            .get(&id)
            .is_some_and(|current| Arc::ptr_eq(current, stream))
        {
            streams.remove(&id);
        }
    }
    pub fn cancel_on_drop(&self) -> tokio_util::sync::DropGuard {
        self.cancel.clone().drop_guard()
    }

    pub async fn cancelled(&self) {
        self.cancel.cancelled().await;
    }

    pub async fn dispatch(
        self: &Arc<Self>,
        frame: talos_app_protocol::relay::RelayToHost,
    ) -> TalosResult<()> {
        super::request::dispatch(self, &self.router, self.media.as_ref(), frame).await
    }

    pub async fn fail_all(&self) {
        self.cancel.cancel();
        for stream in std::mem::take(&mut *self.streams.lock().await).into_values() {
            stream.fail(unavailable()).await;
        }
    }
}
pub(super) fn unavailable() -> TalosError {
    TalosError::new(
        ErrorCode::ServiceUnavailable,
        "Personal computer product connection is unavailable.",
    )
}
