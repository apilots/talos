use axum::http::{header, HeaderMap};
use talos_app_protocol::relay::{RelayRequestIdentity, RelayRouteRegistration};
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

impl RelayLeasePrincipal {
    pub fn check_live(&self, computer_id: &str) -> TalosResult<()> {
        if self.node_id != computer_id
            || self.cancellation.is_cancelled()
            || *self.deadline.borrow() <= tokio::time::Instant::now()
        {
            return Err(crate::state::unavailable());
        }
        Ok(())
    }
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

    /// Authorize ordinary HTTP delivery on an already attached socket. Implementations
    /// may use a revocable live lease. Handshakes and periodic checks stay authoritative.
    async fn authorize_attached(
        &self,
        actor: &Actor,
        auth: &ConnectionAuth,
    ) -> TalosResult<RelayLeasePrincipal> {
        self.authorize_target(actor, &auth.node_id).await?;
        self.authenticate_lease(auth).await
    }

    /// Project a control-authorized caller onto the wire, or deny by default.
    fn admit_delivery(
        &self,
        _actor: &Actor,
        _computer_id: &str,
        _principal: &RelayLeasePrincipal,
    ) -> TalosResult<RelayRequestIdentity> {
        Err(TalosError::new(
            ErrorCode::PermissionDenied,
            "No delivery authority.",
        ))
    }

    fn capability_actor(
        &self,
        _computer_id: &str,
        _principal: RelayLeasePrincipal,
    ) -> TalosResult<Actor> {
        Err(TalosError::new(
            ErrorCode::PermissionDenied,
            "No capability authority.",
        ))
    }

    /// Recheck local context after queueing, immediately before dispatch.
    fn validate_dispatch(&self, _context: &axum::http::Extensions) -> TalosResult<()> {
        Ok(())
    }

    /// Remove ambient credentials before deriving the transport envelope.
    fn strip_request_credentials(&self, headers: &mut HeaderMap) {
        headers.remove(header::AUTHORIZATION);
        headers.remove(header::COOKIE);
        headers.remove(header::PROXY_AUTHORIZATION);
    }

    /// Synchronously authorize a capability-scoped request before lease lookup.
    /// Default-denies so `RelayServer` never exposes a general unauthenticated forwarding port.
    fn authorize_capability_request(
        &self,
        _computer_id: &str,
        _method: &axum::http::Method,
        _path: &str,
    ) -> TalosResult<()> {
        Err(TalosError::new(
            ErrorCode::PermissionDenied,
            "Capability relay request is not permitted.",
        ))
    }

    /// Synchronously validate whether a `2xx` response satisfies the authority's
    /// required route registration policy before releasing status or body.
    fn validate_response_route(
        &self,
        _request_path: &str,
        _has_callback_origin: bool,
        _registration: Option<&RelayRouteRegistration>,
    ) -> TalosResult<()> {
        Ok(())
    }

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

    /// Preserve local authorization context across asynchronous registration.
    /// Extensions never cross the relay wire.
    async fn register_response_route_with_context(
        &self,
        actor: &Actor,
        auth: &ConnectionAuth,
        registration: &RelayRouteRegistration,
        _context: &axum::http::Extensions,
    ) -> TalosResult<()> {
        self.register_response_route(actor, auth, registration)
            .await
    }

    /// Read-only periodic validation of an attached Host connection.
    async fn revalidate_connection(
        &self,
        _auth: &ConnectionAuth,
    ) -> TalosResult<RelayLeasePrincipal> {
        Err(TalosError::new(
            ErrorCode::PermissionDenied,
            "No lease revalidation authority.",
        ))
    }
}
