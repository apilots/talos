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

#[derive(Clone)]
pub(super) struct Outbox {
    senders: [mpsc::Sender<HostToRelay>; 4],
    cancel: CancellationToken,
}
pub struct Receivers {
    position: usize,
    lanes: [mpsc::Receiver<HostToRelay>; 4],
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
                cancel,
            },
            Receivers {
                position: 0,
                lanes: [cr, ir, fr, mr],
            },
        )
    }
    pub(super) async fn send(&self, lane: RelayLane, frame: HostToRelay) -> TalosResult<()> {
        frame.validate()?;
        tokio::select! {_=self.cancel.cancelled()=>Err(unavailable()),r=self.senders[lane.index()].send(frame)=>r.map_err(|_|unavailable())}
    }
    pub(super) fn control(&self, frame: HostToRelay) -> TalosResult<()> {
        frame.validate()?;
        self.senders[0].try_send(frame).map_err(|_| {
            self.cancel.cancel();
            unavailable()
        })
    }
}
impl Receivers {
    pub async fn recv(&mut self) -> Option<HostToRelay> {
        if let Ok(frame) = self.lanes[0].try_recv() {
            return Some(frame);
        }
        for _ in 0..3 {
            self.position = (self.position % 3) + 1;
            if let Ok(frame) = self.lanes[self.position].try_recv() {
                return Some(frame);
            }
        }
        let [control, interactive, file, media] = &mut self.lanes;
        tokio::select! {biased; x=control.recv()=>x,x=interactive.recv()=>x,x=file.recv()=>x,x=media.recv()=>x}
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
