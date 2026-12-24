use talos_app_protocol::relay::RelayRouteRegistration;
use talos_auth::Actor;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::ConnectionAuth;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

/// Verified Computer lease identity returned by `RelayAuthority`.
#[derive(Clone)]
pub struct RelayLeasePrincipal {
    pub node_id: String,
    pub owner_user_id: String,
    pub cancellation: CancellationToken,
    pub deadline: watch::Receiver<tokio::time::Instant>,
}

/// Dependency-inverted Connections authority boundary for `RelayServer`.
#[async_trait::async_trait]
pub trait RelayAuthority: Send + Sync {
    /// Read-only authentication of a Computer's active lease.
    /// Must never install a live lease, cancel a replacement lease, or extend an old deadline.
    async fn authenticate_lease(&self, auth: &ConnectionAuth) -> TalosResult<RelayLeasePrincipal>;

    /// Serialize connection registration transitions for one Computer.
    async fn lock_lifecycle(&self, node_id: &str) -> Box<dyn Send + Sync>;

    /// Authorize a caller to relay HTTP or Media traffic to `computer_id`.
    /// Must enforce strict owner isolation (non-owners / Admins rejected) and relay eligibility.
    async fn authorize_target(&self, actor: &Actor, computer_id: &str) -> TalosResult<()>;

    /// Validate the caller and exact active lease under the per-Computer lifecycle lock,
    /// then register a transient route derived from `RelayResponseHead` before releasing `2xx`.
    async fn register_response_route(
        &self,
        _actor: &Actor,
        _auth: &ConnectionAuth,
        _registration: &RelayRouteRegistration,
    ) -> TalosResult<()> {
        Ok(())
    }

    /// Read-only periodic validation of an attached Host connection.
    async fn revalidate_connection(
        &self,
        auth: &ConnectionAuth,
    ) -> TalosResult<RelayLeasePrincipal> {
        let principal = self.authenticate_lease(auth).await?;
        if principal.node_id != auth.node_id {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Product relay lease no longer matches host node.",
            ));
        }
        self.authorize_target(
            &Actor::regular(principal.owner_user_id.clone()),
            &auth.node_id,
        )
        .await?;
        Ok(principal)
    }
}
