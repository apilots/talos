//! Per-binding activity counters and independent monotonic expiry eviction.

use std::collections::{HashMap, HashSet};

use talos_types::computer_routes::{
    RouteBindingActivity, RouteFailureKind, RouteKind, MAX_ROUTE_BINDING_ACTIVITIES,
};
use tokio::time::Instant;

use super::state::{err, RegistryState};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct BindingKey {
    route_id: String,
    kind: RouteKind,
    binding_revision: u64,
}

impl RegistryState {
    pub(super) fn evict_expired(&mut self, now_mono: Instant) {
        if self
            .lease
            .as_ref()
            .is_some_and(|l| l.lease_deadline <= now_mono)
        {
            self.fence_lease(err(
                RouteFailureKind::LeaseUnavailableOrExpired,
                "Host lease expired.",
            ));
            return;
        }
        let mut removed = false;
        let expired_live: Vec<String> = self
            .live
            .iter()
            .filter(|(_, s)| s.effective_deadline() <= now_mono || s.cancel.is_cancelled())
            .map(|(id, _)| id.clone())
            .collect();
        for id in expired_live {
            if let Some(entry) = self.live.remove(&id) {
                entry.cancel.cancel();
                removed = true;
            }
        }
        for pending in self.pending.values_mut() {
            if !pending.cancel.is_cancelled() && pending.pending_deadline <= now_mono {
                pending.cancel_reason = Some(err(
                    RouteFailureKind::FreshnessExpired,
                    "Pending admission expired before covering sync completed.",
                ));
                pending.cancel.cancel();
                pending.notify.notify_waiters();
            }
        }
        self.revoked_decisions.retain(|_, until| *until > now_mono);
        self.cancelled_pending.retain(|_, until| *until > now_mono);
        if removed {
            self.bump_activity_generation();
            if !self.has_active_work() {
                self.next_periodic_sync_at = None;
                self.staged_snapshot = None;
            }
        }
    }

    pub(super) fn next_expiry_deadline(&self) -> Option<Instant> {
        let mut earliest = self.lease.as_ref().map(|l| l.lease_deadline);
        for s in self.live.values() {
            let d = s.effective_deadline();
            earliest = Some(earliest.map_or(d, |e| e.min(d)));
        }
        for p in self.pending.values() {
            if !p.cancel.is_cancelled() {
                earliest = Some(earliest.map_or(p.pending_deadline, |e| e.min(p.pending_deadline)));
            }
        }
        earliest
    }

    pub(super) fn can_track_binding_activity(
        &self,
        route_id: &str,
        kind: RouteKind,
        binding_revision: u64,
    ) -> bool {
        let mut distinct: HashSet<(&str, RouteKind, u64)> = HashSet::new();
        for p in self.pending.values().filter(|p| !p.cancel.is_cancelled()) {
            distinct.insert((&p.route_id, p.route_kind, p.binding_revision));
        }
        for s in self.live.values().filter(|s| !s.cancel.is_cancelled()) {
            distinct.insert((
                &s.principal.route_id,
                s.principal.route_kind,
                s.principal.binding.binding_revision,
            ));
        }
        distinct.contains(&(route_id, kind, binding_revision))
            || distinct.len() < MAX_ROUTE_BINDING_ACTIVITIES
    }

    pub(super) fn binding_activities(&self) -> Vec<RouteBindingActivity> {
        let mut counts: HashMap<BindingKey, (u32, u32)> = HashMap::new();
        for p in self.pending.values().filter(|p| !p.cancel.is_cancelled()) {
            let key = BindingKey {
                route_id: p.route_id.clone(),
                kind: p.route_kind,
                binding_revision: p.binding_revision,
            };
            counts.entry(key).or_insert((0, 0)).0 += 1;
        }
        for s in self.live.values().filter(|s| !s.cancel.is_cancelled()) {
            let key = BindingKey {
                route_id: s.principal.route_id.clone(),
                kind: s.principal.route_kind,
                binding_revision: s.principal.binding.binding_revision,
            };
            counts.entry(key).or_insert((0, 0)).1 += 1;
        }
        let mut out: Vec<RouteBindingActivity> = counts
            .into_iter()
            .map(|(k, (pending_count, active_count))| RouteBindingActivity {
                route_id: k.route_id,
                kind: k.kind,
                binding_revision: k.binding_revision,
                activity_generation: self.activity_generation,
                pending_count,
                active_count,
            })
            .collect();
        out.sort_by(|a, b| {
            a.route_id
                .cmp(&b.route_id)
                .then_with(|| route_kind_rank(a.kind).cmp(&route_kind_rank(b.kind)))
                .then_with(|| a.binding_revision.cmp(&b.binding_revision))
        });
        out
    }

    pub(super) fn binding_activity(
        &self,
        route_id: &str,
        kind: RouteKind,
        binding_revision: u64,
    ) -> RouteBindingActivity {
        let pending_count = self
            .pending
            .values()
            .filter(|p| {
                !p.cancel.is_cancelled()
                    && p.route_id == route_id
                    && p.route_kind == kind
                    && p.binding_revision == binding_revision
            })
            .count() as u32;
        let active_count = self
            .live
            .values()
            .filter(|s| {
                !s.cancel.is_cancelled()
                    && s.principal.route_id == route_id
                    && s.principal.route_kind == kind
                    && s.principal.binding.binding_revision == binding_revision
            })
            .count() as u32;
        RouteBindingActivity {
            route_id: route_id.to_owned(),
            kind,
            binding_revision,
            activity_generation: self.activity_generation,
            pending_count,
            active_count,
        }
    }
}

fn route_kind_rank(kind: RouteKind) -> u8 {
    match kind {
        RouteKind::Direct => 0,
        RouteKind::Tunnel => 1,
        RouteKind::Native => 2,
    }
}
