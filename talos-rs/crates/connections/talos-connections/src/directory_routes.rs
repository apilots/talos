//! Route-control extensions for [`ConnectionsDirectory`].
//!
//! Keeps Host route-state, redemption, and authorization-sync on the authoritative
//! in-memory lease table with zero SQLite calls on the steady-state path.

use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use talos_auth::Actor;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{ConnectionAuth, NodeHealth, NodeStatus};
use tokio_util::sync::CancellationToken;

use crate::directory::ConnectionsDirectory;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AuthorizedNodeSnapshot {
    pub(crate) status: NodeStatus,
    pub(crate) healthy_and_recent: bool,
}

impl ConnectionsDirectory {
    /// Authenticate an active Host lease strictly from the authoritative in-memory
    /// lease table (zero SQLite calls, never installs a missing lease).
    ///
    /// Returns `(owner_user_id, lease_expires_at, lease_cancellation)`.
    pub(crate) async fn authenticate_live_lease_in_memory(
        &self,
        auth: &ConnectionAuth,
    ) -> TalosResult<(String, i64, CancellationToken)> {
        if auth.node_id.trim().is_empty() || auth.token.is_empty() {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Computer authentication failed.",
            ));
        }
        let actual_hash: [u8; 32] = Sha256::digest(auth.token.as_bytes()).into();
        let now = chrono::Utc::now().timestamp();
        let now_instant = tokio::time::Instant::now();

        let leases = self.leases.read().await;
        let live = leases.get(&auth.node_id).ok_or_else(|| {
            TalosError::new(
                ErrorCode::Unauthenticated,
                "Computer has no active in-memory lease.",
            )
        })?;
        if live.cancellation.is_cancelled()
            || !bool::from(live.lease_token_hash.ct_eq(&actual_hash))
        {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Computer lease authentication failed.",
            ));
        }
        let Some(expires_at) = live.authorized_until else {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Computer lease is transitioning or revoked.",
            ));
        };
        if expires_at <= now || *live.deadline_tx.borrow() <= now_instant {
            return Err(TalosError::new(
                ErrorCode::ResourceExpired,
                "Computer lease has expired.",
            ));
        }
        Ok((
            live.owner_user_id.clone(),
            expires_at,
            live.cancellation.clone(),
        ))
    }

    /// Return the current in-memory lease expiry for an owner-matched live Host lease.
    pub(crate) async fn live_lease_snapshot(
        &self,
        node_id: &str,
        expected_owner: &str,
    ) -> Option<i64> {
        self.demand_lease(node_id, expected_owner)
            .await
            .map(|v| v.0)
    }

    pub(crate) async fn demand_lease(
        &self,
        node_id: &str,
        expected_owner: &str,
    ) -> Option<(i64, CancellationToken)> {
        self.resource_lease(node_id, expected_owner)
            .await
            .map(|(expiry, cancel, _)| (expiry, cancel))
    }

    pub(crate) async fn resource_lease(
        &self,
        node_id: &str,
        expected_owner: &str,
    ) -> Option<(i64, CancellationToken, [u8; 32])> {
        let now = chrono::Utc::now().timestamp();
        let now_instant = tokio::time::Instant::now();
        let leases = self.leases.read().await;
        let live = leases.get(node_id)?;
        if live.owner_user_id != expected_owner
            || live.cancellation.is_cancelled()
            || *live.deadline_tx.borrow() <= now_instant
        {
            return None;
        }
        live.authorized_until
            .filter(|&exp| exp > now)
            .map(|exp| (exp, live.cancellation.clone(), live.lease_token_hash))
    }

    /// Read-only owner-filtered node status and health/heartbeat freshness lookup.
    /// Reads directly from SQLite so heartbeat freshness (< 30s) is never masked by cached pages.
    /// Returns `Ok(None)` for unknown, revoked, or other-account Computers without leaking existence.
    pub(crate) async fn authorized_node_snapshot(
        &self,
        actor: &Actor,
        node_id: &str,
    ) -> TalosResult<Option<AuthorizedNodeSnapshot>> {
        if actor.auth_disabled || actor.user_id.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Authentication is required.",
            ));
        }
        let Some(node) = self.store().get_node(node_id).await? else {
            return Ok(None);
        };
        if node.revoked || node.owner_user_id != actor.user_id {
            return Ok(None);
        }
        let now = chrono::Utc::now().timestamp();
        let heartbeat_recent = node
            .last_heartbeat_at
            .is_some_and(|hb| hb <= now && now.saturating_sub(hb) < 30);
        let healthy_and_recent = node.status == NodeStatus::Enabled
            && node.health == NodeHealth::Healthy
            && heartbeat_recent;
        Ok(Some(AuthorizedNodeSnapshot {
            status: node.status,
            healthy_and_recent,
        }))
    }
}
