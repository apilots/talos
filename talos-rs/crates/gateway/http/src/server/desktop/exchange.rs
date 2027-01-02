//! Single-use viewer handles local to one authenticated listener. The service
//! ticket stays on the Host and cannot be presented through another ingress.
use super::{denied, viewer_capacity_exhausted};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use talos_error::TalosResult;
use talos_types::DesktopViewGrant;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Clone, Default)]
pub(in crate::server) struct ViewerTickets(Arc<Mutex<HashMap<Uuid, Pending>>>);

struct Pending {
    scope: [u8; 32],
    stream: String,
    ticket: String,
    deadline: Instant,
    cancellation: CancellationToken,
}

#[derive(Clone)]
pub(in crate::server) struct TicketIssuer {
    tickets: ViewerTickets,
    scope: [u8; 32],
    cancellation: CancellationToken,
}

impl ViewerTickets {
    pub(in crate::server) fn issuer(
        &self,
        scope: [u8; 32],
        cancellation: CancellationToken,
    ) -> TicketIssuer {
        TicketIssuer {
            tickets: self.clone(),
            scope,
            cancellation,
        }
    }

    pub(super) fn redeem(
        &self,
        handle: &str,
        stream: &str,
        scope: [u8; 32],
    ) -> TalosResult<String> {
        let key = Uuid::parse_str(handle).map_err(|_| denied())?;
        let mut entries = self.0.lock().map_err(|_| denied())?;
        let entry = entries.get(&key).ok_or_else(denied)?;
        if entry.scope != scope
            || entry.stream != stream
            || entry.cancellation.is_cancelled()
            || entry.deadline <= Instant::now()
        {
            return Err(denied());
        }
        Ok(entries.remove(&key).ok_or_else(denied)?.ticket)
    }
}

impl TicketIssuer {
    pub(super) fn issue(self, grant: &mut DesktopViewGrant) -> TalosResult<()> {
        if self.cancellation.is_cancelled() {
            return Err(denied());
        }
        let mut entries = self.tickets.0.lock().map_err(|_| denied())?;
        let now = Instant::now();
        entries.retain(|_, entry| entry.deadline > now && !entry.cancellation.is_cancelled());
        if entries.len() >= 64 {
            return Err(viewer_capacity_exhausted());
        }
        let key = Uuid::new_v4();
        entries.insert(
            key,
            Pending {
                scope: self.scope,
                stream: grant.stream_id.clone(),
                ticket: std::mem::replace(&mut grant.ticket, key.to_string()),
                deadline: now + Duration::from_secs(30),
                cancellation: self.cancellation,
            },
        );
        Ok(())
    }
}
