//! Resolve control-plane admission before entering the byte transport.
//! Never hold the connections table lock across an authority call.
use crate::{
    state::{self, Connection},
    RelayAuthority, RelayMediaStream, RelayServer,
};
use axum::{
    body::Body,
    http::{Request, Response},
};
use std::sync::Arc;
use talos_app_protocol::relay::{RelayMediaKind, RelayRouteRegistration};
use talos_auth::Actor;
use talos_error::TalosResult;

/// Local-only continuation binding. Neither the token nor the connection itself
/// is retained by a pending continuation.
#[derive(Clone)]
pub struct RelayAttachment {
    id: uuid::Uuid,
    disconnected: tokio_util::sync::CancellationToken,
    revoked: tokio_util::sync::CancellationToken,
    deadline: tokio::sync::watch::Receiver<tokio::time::Instant>,
}

impl RelayAttachment {
    fn from_connection(connection: &Connection, principal: &crate::RelayLeasePrincipal) -> Self {
        Self {
            id: connection.id,
            disconnected: connection.cancel.clone(),
            revoked: principal.cancellation.clone(),
            deadline: principal.deadline.clone(),
        }
    }

    pub fn id(&self) -> uuid::Uuid {
        self.id
    }

    pub fn active(&self) -> bool {
        !self.disconnected.is_cancelled()
            && !self.revoked.is_cancelled()
            && *self.deadline.borrow() > tokio::time::Instant::now()
    }

    pub fn matches_lease(&self, principal: &crate::RelayLeasePrincipal) -> bool {
        self.deadline.same_channel(&principal.deadline) && self.active()
    }

    pub async fn cancelled(&self) {
        let mut deadline = self.deadline.clone();
        loop {
            let until = *deadline.borrow_and_update();
            tokio::select! {
                _ = self.disconnected.cancelled() => return,
                _ = self.revoked.cancelled() => return,
                _ = tokio::time::sleep_until(until) => if !self.active() {return},
                changed = deadline.changed() => if changed.is_err() {return},
            }
        }
    }
}

impl RelayServer {
    pub(super) fn validate_dispatch(
        &self,
        connection: &Connection,
        principal: &crate::RelayLeasePrincipal,
        context: &axum::http::Extensions,
    ) -> TalosResult<()> {
        principal.check_live(&connection.auth.node_id)?;
        if connection.cancel.is_cancelled()
            || context.get::<RelayAttachment>().is_some_and(|binding| {
                binding.id != connection.id || !binding.matches_lease(principal)
            })
        {
            return Err(state::unavailable());
        }
        self.inner.authority.validate_dispatch(context)
    }

    /// Forward a capability-scoped request authorized synchronously by `RelayAuthority`.
    /// `RelayAuthority::authorize_capability_request` default-denies so this port never
    /// becomes a general unauthenticated forwarder.
    pub async fn forward_capability(
        &self,
        computer_id: &str,
        request: Request<Body>,
    ) -> TalosResult<Response<Body>> {
        self.inner.authority.authorize_capability_request(
            computer_id,
            request.method(),
            request.uri().path(),
        )?;
        let connection = self
            .inner
            .connections
            .read()
            .await
            .get(computer_id)
            .cloned()
            .ok_or_else(state::unavailable)?;
        let principal = self
            .inner
            .authority
            .authenticate_lease(&connection.auth)
            .await?;
        let actor = self
            .inner
            .authority
            .capability_actor(computer_id, principal)?;
        if connection.cancel.is_cancelled() {
            return Err(state::unavailable());
        }
        self.forward_on_connection(&actor, computer_id, connection, request)
            .await
    }

    /// Return the active host attachment authorized for `actor` on `computer_id`.
    /// Returns `Ok(None)` when no live connection matches the current lease.
    pub async fn attachment(
        &self,
        actor: &Actor,
        computer_id: &str,
    ) -> TalosResult<Option<RelayAttachment>> {
        let connection = self
            .inner
            .connections
            .read()
            .await
            .get(computer_id)
            .cloned();
        let Some(connection) = connection.filter(|c| !c.cancel.is_cancelled()) else {
            self.inner
                .authority
                .authorize_target(actor, computer_id)
                .await?;
            return Ok(None);
        };
        let principal = match self
            .inner
            .authority
            .authorize_attached(actor, &connection.auth)
            .await
        {
            Ok(principal) => principal,
            // Lease retirement can precede socket teardown. Never report
            // absence to a caller who cannot see this target.
            Err(error)
                if matches!(
                    error.error_code(),
                    talos_error::ErrorCode::Unauthenticated
                        | talos_error::ErrorCode::ResourceExpired
                ) =>
            {
                self.inner
                    .authority
                    .authorize_target(actor, computer_id)
                    .await?;
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        self.inner
            .authority
            .admit_delivery(actor, computer_id, &principal)?;
        let attachment = RelayAttachment::from_connection(&connection, &principal);
        Ok(attachment.active().then_some(attachment))
    }

    /// Forward an authorized personal product request through its attached host.
    /// Cloud products use their own Service path and are rejected here.
    pub async fn forward(
        &self,
        actor: &Actor,
        computer_id: &str,
        request: Request<Body>,
    ) -> TalosResult<Response<Body>> {
        let connection = self
            .inner
            .connections
            .read()
            .await
            .get(computer_id)
            .cloned();
        let Some(connection) = connection else {
            // Preserve owner isolation and error semantics for offline targets.
            self.inner
                .authority
                .authorize_target(actor, computer_id)
                .await?;
            return Err(state::unavailable());
        };
        self.forward_on_connection(actor, computer_id, connection, request)
            .await
    }

    async fn forward_on_connection(
        &self,
        actor: &Actor,
        computer_id: &str,
        connection: Arc<Connection>,
        mut request: Request<Body>,
    ) -> TalosResult<Response<Body>> {
        let principal = self
            .inner
            .authority
            .authorize_attached(actor, &connection.auth)
            .await?;
        let identity = self
            .inner
            .authority
            .admit_delivery(actor, computer_id, &principal)?;
        if connection.cancel.is_cancelled() {
            return Err(state::unavailable());
        }
        self.inner
            .authority
            .strip_request_credentials(request.headers_mut());
        let registration = ResponseRegistration {
            actor,
            computer_id,
            authority: self.inner.authority.as_ref(),
        };
        self.send_request(connection, request, principal, identity, registration)
            .await
    }

    /// Open a bidirectional stream on the media lane.
    pub async fn open_media(
        &self,
        actor: &Actor,
        computer_id: &str,
        media_stream_id: String,
        ticket: String,
        kind: RelayMediaKind,
    ) -> TalosResult<RelayMediaStream> {
        self.open_media_with_context(
            actor,
            computer_id,
            media_stream_id,
            ticket,
            kind,
            Default::default(),
        )
        .await
    }

    pub async fn open_media_with_context(
        &self,
        actor: &Actor,
        computer_id: &str,
        media_stream_id: String,
        ticket: String,
        kind: RelayMediaKind,
        context: axum::http::Extensions,
    ) -> TalosResult<RelayMediaStream> {
        self.inner
            .authority
            .authorize_target(actor, computer_id)
            .await?;
        let connection = self
            .inner
            .connections
            .read()
            .await
            .get(computer_id)
            .cloned()
            .ok_or_else(state::unavailable)?;
        if connection.cancel.is_cancelled() {
            return Err(state::unavailable());
        }
        let principal = self
            .inner
            .authority
            .authenticate_lease(&connection.auth)
            .await?;
        let identity = self
            .inner
            .authority
            .admit_delivery(actor, computer_id, &principal)?;
        self.send_media(
            connection,
            principal,
            (identity, context),
            media_stream_id,
            ticket,
            kind,
        )
        .await
    }
}

pub(super) struct ResponseRegistration<'a> {
    authority: &'a dyn RelayAuthority,
    actor: &'a Actor,
    computer_id: &'a str,
}

impl ResponseRegistration<'_> {
    pub(super) fn validate(
        &self,
        uri: &axum::http::Uri,
        context: &axum::http::Extensions,
        registration: Option<&RelayRouteRegistration>,
    ) -> TalosResult<()> {
        self.authority.validate_response_route(
            uri.path(),
            context
                .get::<talos_app_protocol::relay::RelayCallbackOrigin>()
                .is_some(),
            registration,
        )
    }

    pub(super) fn is_current(&self, connection: &Connection) -> bool {
        !connection.cancel.is_cancelled() && connection.auth.node_id == self.computer_id
    }

    pub(super) async fn register(
        &self,
        connection: &Connection,
        registration: &RelayRouteRegistration,
        context: &mut axum::http::Extensions,
        principal: &crate::RelayLeasePrincipal,
    ) -> TalosResult<()> {
        context.insert(RelayAttachment::from_connection(connection, principal));
        self.authority
            .register_response_route_with_context(
                self.actor,
                &connection.auth,
                registration,
                context,
            )
            .await
    }
}
