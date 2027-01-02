//! Bound large DATA queued across streams, including bytes handed to TCP.
//! Only a WebSocket pong returns this budget. Stream credit still governs
//! actual consumption and does not depend on the transport probe.
use super::state::Connection;
use std::{
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
    time::{Duration, Instant},
};
use talos_app_protocol::relay::{HostToRelay, RELAY_CHUNK_BYTES};
use tokio::sync::{Semaphore, SemaphorePermit};

const WINDOW: usize = 5 * RELAY_CHUNK_BYTES;
const MIN_FRAME: usize = RELAY_CHUNK_BYTES / 4;

pub(super) fn charge(frame: &HostToRelay) -> Option<usize> {
    match frame {
        HostToRelay::Data { data, .. } if data.len() >= MIN_FRAME => Some(data.len()),
        _ => None,
    }
}

// Estimate drain rate over a train of acknowledgements, independently
// of the initial round trip. Avoid enlarging the window after one
// cumulative pong or after a long pause between bursts.
struct Feedback {
    returned: u64,
    issued: u64,
    sample: Option<(Instant, u64)>,
    window: u64,
}

impl Default for Feedback {
    fn default() -> Self {
        Self {
            returned: 0,
            issued: WINDOW as u64,
            sample: None,
            window: WINDOW as u64,
        }
    }
}

impl Feedback {
    fn release(&mut self, end: u64, now: Instant) -> usize {
        if end <= self.returned {
            return 0;
        }
        let delta = end - self.returned;
        self.returned = end;
        let (start, offset) = *self.sample.get_or_insert((now, end));
        let elapsed = now.duration_since(start);
        let bytes = end - offset;
        if elapsed > Duration::from_millis(100) {
            self.window = WINDOW as u64;
            self.sample = Some((now, end));
        } else if delta > RELAY_CHUNK_BYTES as u64 {
            self.sample = Some((now, end));
        } else if bytes >= 3 * RELAY_CHUNK_BYTES as u64 {
            // Aim for about 50 ms of queued bulk data, capped at one
            // eight-stream burst. Decreases withhold future returns.
            let estimated = bytes * 50_000 / (elapsed.as_micros() as u64).max(1);
            self.window = estimated.clamp(WINDOW as u64, 4 * 1024 * 1024);
            self.sample = Some((now, end));
        }
        let next = end + self.window;
        let grant = next.saturating_sub(self.issued);
        self.issued = self.issued.max(next);
        grant as usize
    }
}

pub(super) struct Flight {
    credit: Semaphore,
    sent: AtomicU64,
    feedback: Mutex<Feedback>,
}

impl Default for Flight {
    fn default() -> Self {
        Self {
            credit: Semaphore::new(WINDOW),
            sent: AtomicU64::new(0),
            feedback: Mutex::new(Feedback::default()),
        }
    }
}

impl Flight {
    pub(super) async fn reserve(&self, size: usize) -> Option<SemaphorePermit<'_>> {
        if self.credit.is_closed() {
            return None;
        }
        match tokio::time::timeout(
            Duration::from_secs(2),
            self.credit.acquire_many(size as u32),
        )
        .await
        {
            Ok(permit) => permit.ok(),
            Err(_) => {
                // A proxy can suppress pongs. Fall back to the existing bounded
                // stream windows for the lifetime of this connection.
                self.credit.close();
                None
            }
        }
    }
}

impl Connection {
    /// Call once, in wire order, for each outgoing frame. The extra byte
    /// keeps delivery watermarks distinct from eight-byte liveness nonces.
    pub fn delivery_probe(&self, frame: &HostToRelay) -> Option<[u8; 9]> {
        let size = charge(frame)? as u64;
        let flight = &self.outgoing.flight;
        if flight.credit.is_closed() {
            return None;
        }
        let end = flight.sent.fetch_add(size, Ordering::Relaxed) + size;
        let mut bytes = [0; 9];
        bytes[1..].copy_from_slice(&end.to_be_bytes());
        Some(bytes)
    }

    /// A later pong also covers earlier probes the peer may have skipped.
    pub fn delivered(&self, bytes: &[u8]) {
        let [0, counter @ ..] = bytes else { return };
        let Ok(counter) = <[u8; 8]>::try_from(counter) else {
            return;
        };
        let end = u64::from_be_bytes(counter);
        let flight = &self.outgoing.flight;
        if end > flight.sent.load(Ordering::Relaxed) || flight.credit.is_closed() {
            return;
        }
        let grant = flight
            .feedback
            .lock()
            .expect("relay feedback lock")
            .release(end, Instant::now());
        if grant != 0 {
            flight.credit.add_permits(grant);
        }
    }
}
