//! Project authenticated Host liveness onto directory rows without waking a connector.
use std::sync::Arc;
use subtle::ConstantTimeEq;
use talos_types::{NodeHealth, NodeStatus, PublicForwarderKind};

use super::{LiveLease, StoredNode};

#[derive(Clone, Default)]
pub(super) struct RouteAvailabilitySource {
    pub(super) public_forwarder: Option<PublicForwarderKind>,
    pub(super) route_control:
        Option<Arc<std::sync::RwLock<Option<Arc<crate::http_routes::RouteControl>>>>>,
}

impl RouteAvailabilitySource {
    pub(super) fn native_wss_configured(&self) -> bool {
        !matches!(self.public_forwarder, Some(PublicForwarderKind::Cloudflare))
    }

    pub(super) fn current_route_control(&self) -> Option<Arc<crate::http_routes::RouteControl>> {
        let forwarder = self.public_forwarder?;
        let control = self
            .route_control
            .as_ref()?
            .read()
            .expect("route control lock")
            .clone()?;
        (control.public_forwarder() == forwarder).then_some(control)
    }
}

fn heartbeat_is_recent(last_heartbeat_at: Option<i64>, now: i64) -> bool {
    last_heartbeat_at
        .is_some_and(|heartbeat| heartbeat <= now && now.saturating_sub(heartbeat) < 30)
}

fn has_healthy_live_lease(
    node: &StoredNode,
    live: Option<&LiveLease>,
    now: i64,
    now_instant: tokio::time::Instant,
) -> bool {
    if node.revoked
        || node.owner_user_id.trim().is_empty()
        || node.status != NodeStatus::Enabled
        || node.health != NodeHealth::Healthy
        || node.lease_expires_at.is_none_or(|exp| exp <= now)
        || !heartbeat_is_recent(node.last_heartbeat_at, now)
    {
        return false;
    }
    let Some(stored_hash) = node.lease_token_hash.as_deref() else {
        return false;
    };
    let Some(live) = live else {
        return false;
    };
    live.owner_user_id == node.owner_user_id
        && !live.cancellation.is_cancelled()
        && live.authorized_until.is_some_and(|exp| exp > now)
        && *live.deadline_tx.borrow() > now_instant
        && stored_hash.len() == live.lease_token_hash.len()
        && bool::from(stored_hash.ct_eq(&live.lease_token_hash))
}

pub(super) fn is_node_available(
    node: &StoredNode,
    live: Option<&LiveLease>,
    relay_connected: bool,
    route_availability: Option<&crate::http_routes::RouteAvailabilityGuard<'_>>,
    now: i64,
    now_instant: tokio::time::Instant,
) -> bool {
    if !has_healthy_live_lease(node, live, now, now_instant) {
        return false;
    }
    if relay_connected {
        return true;
    }
    route_availability.is_some_and(|guard| guard.is_host_selectable(&node.node_id, now))
}
