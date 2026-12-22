use talos_auth::Actor;
use talos_error::TalosResult;
use talos_types::ConnectionAuth;
use tokio_util::sync::CancellationToken;

/// Verified Computer lease identity returned by `RelayAuthority`.
#[derive(Clone)]
pub struct RelayLeasePrincipal {
    pub node_id: String,
    pub owner_user_id: String,
    pub cancellation: CancellationToken,
}

/// Dependency-inverted control-plane boundary for `RelayServer`.
#[async_trait::async_trait]
pub trait RelayAuthority: Send + Sync {
    /// Authenticate a Computer's active lease during WSS Hello and periodic revalidation.
    async fn authenticate_lease(&self, auth: &ConnectionAuth) -> TalosResult<RelayLeasePrincipal>;

    /// Serialize connection registration transitions for one Computer.
    async fn lock_lifecycle(&self, node_id: &str) -> Box<dyn Send + Sync>;

    /// Authorize a caller to relay HTTP or Media traffic to `computer_id`.
    /// Must enforce strict owner isolation (non-owners / Admins rejected) and relay eligibility.
    async fn authorize_target(&self, actor: &Actor, computer_id: &str) -> TalosResult<()>;
}
