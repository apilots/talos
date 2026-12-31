//! Owner and live lease checks for authenticated Computer delivery.

use super::{
    ensure_actor, not_found, not_owner, now_secs, sha256_bytes, unauthenticated,
    ConnectionsDirectory,
};
use subtle::ConstantTimeEq;
use talos_auth::Actor;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_relay_server::{RelayAuthority, RelayLeasePrincipal};
use talos_types::{ConnectionAuth, NodeStatus};

#[async_trait::async_trait]
impl RelayAuthority for ConnectionsDirectory {
    fn admit_delivery(
        &self,
        actor: &Actor,
        computer_id: &str,
        principal: &RelayLeasePrincipal,
    ) -> TalosResult<talos_app_protocol::relay::RelayRequestIdentity> {
        principal.check_live(computer_id)?;
        ensure_actor(actor)?;
        if principal.owner_user_id != actor.user_id {
            return Err(not_owner());
        }
        Ok(talos_app_protocol::relay::RelayRequestIdentity(Actor {
            selected_computer: None,
            request_origin: actor.request_origin,
            user_id: actor.user_id.clone(),
            username: actor.username.clone(),
            role: actor.role,
            user_type: actor.user_type,
            access_token: None,
            auth_disabled: false,
        }))
    }

    async fn authenticate_lease(&self, auth: &ConnectionAuth) -> TalosResult<RelayLeasePrincipal> {
        let (node, lease_hash, _now) = self.authenticate_db_lease(auth).await?;
        let (cancellation, deadline) = self.lookup_live_lease(&node.node_id, &lease_hash).await?;
        Ok(RelayLeasePrincipal {
            node_id: node.node_id,
            owner_user_id: node.owner_user_id,
            cancellation,
            deadline,
        })
    }

    async fn revalidate_connection(
        &self,
        auth: &ConnectionAuth,
    ) -> TalosResult<RelayLeasePrincipal> {
        let principal = self.authenticate_lease(auth).await?;
        if principal.node_id != auth.node_id {
            return Err(unauthenticated());
        }
        Ok(principal)
    }

    async fn lock_lifecycle(&self, node_id: &str) -> Box<dyn Send + Sync> {
        Box::new(self.acquire_lifecycle_lock(node_id).await)
    }

    async fn authorize_attached(
        &self,
        actor: &Actor,
        auth: &ConnectionAuth,
    ) -> TalosResult<RelayLeasePrincipal> {
        ensure_actor(actor)?;
        {
            let leases = self.leases.read().await;
            if let Some(live) = leases.get(&auth.node_id).filter(|live| {
                live.authorized_until
                    .is_some_and(|expiry| expiry > now_secs())
            }) {
                if live.owner_user_id != actor.user_id {
                    return Err(not_owner());
                }
                if live.cancellation.is_cancelled()
                    || *live.deadline_tx.borrow() <= tokio::time::Instant::now()
                    || !bool::from(
                        live.lease_token_hash
                            .ct_eq(&sha256_bytes(auth.token.as_bytes())),
                    )
                {
                    return Err(unauthenticated());
                }
                return Ok(RelayLeasePrincipal {
                    node_id: auth.node_id.clone(),
                    owner_user_id: live.owner_user_id.clone(),
                    cancellation: live.cancellation.clone(),
                    deadline: live.deadline_tx.subscribe(),
                });
            }
        }
        // No optimistic grant on a missing, expired or transitioning generation.
        let _guard = self.acquire_lifecycle_lock(&auth.node_id).await;
        self.authorize_target(actor, &auth.node_id).await?;
        self.authenticate_lease(auth).await
    }

    async fn authorize_target(&self, actor: &Actor, computer_id: &str) -> TalosResult<()> {
        ensure_actor(actor)?;
        let node = self
            .store
            .get_node(computer_id)
            .await?
            .ok_or_else(not_found)?;
        if node.revoked {
            return Err(not_found());
        }
        if node.owner_user_id != actor.user_id {
            return Err(not_owner());
        }
        if node.status != NodeStatus::Enabled {
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Computer is disabled.",
            ));
        }
        Ok(())
    }
}
