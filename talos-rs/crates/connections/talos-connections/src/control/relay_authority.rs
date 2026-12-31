//! Relay dispatch and continuation registration under the issuing lease.

#[cfg(test)]
use super::RouteTestHooks;
use crate::control::{device_proof, edge_policy};
use crate::directory::ConnectionsDirectory;
use crate::tickets::{DesktopTicketRouter, OAuthCallbackRouter};
use std::sync::Arc;
use talos_auth::Actor;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_relay_server::RelayAuthority;
use talos_types::ConnectionAuth;

pub(super) struct ConnectionsRelayAuthority {
    pub(super) directory: Arc<ConnectionsDirectory>,
    pub(super) desktop_tickets: Arc<DesktopTicketRouter>,
    pub(super) oauth_callbacks: Arc<OAuthCallbackRouter>,
    #[cfg(test)]
    pub(super) route_test_hooks: Arc<tokio::sync::Mutex<Option<RouteTestHooks>>>,
}

#[async_trait::async_trait]
impl RelayAuthority for ConnectionsRelayAuthority {
    fn admit_delivery(
        &self,
        actor: &Actor,
        computer_id: &str,
        principal: &talos_relay_server::RelayLeasePrincipal,
    ) -> TalosResult<talos_app_protocol::relay::RelayRequestIdentity> {
        self.directory.admit_delivery(actor, computer_id, principal)
    }

    async fn authenticate_lease(
        &self,
        auth: &ConnectionAuth,
    ) -> TalosResult<talos_relay_server::RelayLeasePrincipal> {
        self.directory.authenticate_lease(auth).await
    }

    async fn revalidate_connection(
        &self,
        auth: &ConnectionAuth,
    ) -> TalosResult<talos_relay_server::RelayLeasePrincipal> {
        self.directory.revalidate_connection(auth).await
    }

    async fn lock_lifecycle(&self, node_id: &str) -> Box<dyn Send + Sync> {
        self.directory.lock_lifecycle(node_id).await
    }

    async fn authorize_target(&self, actor: &Actor, computer_id: &str) -> TalosResult<()> {
        self.directory.authorize_target(actor, computer_id).await
    }

    async fn authorize_attached(
        &self,
        actor: &Actor,
        auth: &ConnectionAuth,
    ) -> TalosResult<talos_relay_server::RelayLeasePrincipal> {
        self.directory.authorize_attached(actor, auth).await
    }

    fn capability_actor(
        &self,
        computer_id: &str,
        principal: talos_relay_server::RelayLeasePrincipal,
    ) -> TalosResult<Actor> {
        principal.check_live(computer_id)?;
        Ok(Actor::regular(principal.owner_user_id))
    }

    fn validate_dispatch(&self, context: &axum::http::Extensions) -> TalosResult<()> {
        if context
            .get::<device_proof::Admission>()
            .is_some_and(|guard| !guard.valid())
            || context
                .get::<talos_relay_server::RelayAttachment>()
                .is_some_and(|attachment| !attachment.active())
        {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Request authorization expired.",
            ));
        }
        Ok(())
    }

    fn authorize_capability_request(
        &self,
        _computer_id: &str,
        method: &axum::http::Method,
        path: &str,
    ) -> TalosResult<()> {
        edge_policy::authorize_preview_capability_request(method, path)
    }

    fn validate_response_route(
        &self,
        request_path: &str,
        has_callback_origin: bool,
        registration: Option<&talos_app_protocol::relay::RelayRouteRegistration>,
    ) -> TalosResult<()> {
        edge_policy::validate_required_route_registration(
            request_path,
            has_callback_origin,
            registration,
        )
    }

    async fn register_response_route_with_context(
        &self,
        actor: &Actor,
        auth: &ConnectionAuth,
        registration: &talos_app_protocol::relay::RelayRouteRegistration,
        context: &axum::http::Extensions,
    ) -> TalosResult<()> {
        #[cfg(test)]
        let hooks = self.route_test_hooks.lock().await.clone();
        #[cfg(test)]
        if let Some(before) = hooks.as_ref().and_then(|h| h.before_lock.as_ref()) {
            before().await;
        }
        let _guard = self.directory.lock_lifecycle(&auth.node_id).await;
        let principal = self.directory.authenticate_lease(auth).await?;
        if principal.node_id != auth.node_id
            || principal.cancellation.is_cancelled()
            || *principal.deadline.borrow() <= tokio::time::Instant::now()
        {
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Personal computer product connection is unavailable.",
            ));
        }
        if principal.owner_user_id != actor.user_id {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Only the Computer owner may access this Computer.",
            ));
        }
        self.directory
            .authorize_target(actor, &auth.node_id)
            .await?;
        self.validate_dispatch(context)?;
        let attachment = context
            .get::<talos_relay_server::RelayAttachment>()
            .filter(|attachment| attachment.matches_lease(&principal))
            .cloned()
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::PermissionDenied,
                    "Missing issuing Host attachment.",
                )
            })?;
        let admission = (
            context.get::<device_proof::Admission>().cloned(),
            Some(attachment),
        );
        match registration {
            talos_app_protocol::relay::RelayRouteRegistration::McpOAuthCallback {
                state_digest,
                expires_at,
            } => self.oauth_callbacks.remember_admitted(
                admission,
                &auth.node_id,
                &actor.user_id,
                state_digest,
                *expires_at,
            )?,
            talos_app_protocol::relay::RelayRouteRegistration::DesktopMedia {
                ticket_digest,
                media_stream_id,
                expires_at,
            } => self.desktop_tickets.remember_admitted(
                admission,
                &auth.node_id,
                &actor.user_id,
                ticket_digest,
                media_stream_id,
                *expires_at,
            )?,
        }
        #[cfg(test)]
        if let Some(after) = hooks.as_ref().and_then(|h| h.after_insert.as_ref()) {
            after().await;
        }
        Ok(())
    }
}
