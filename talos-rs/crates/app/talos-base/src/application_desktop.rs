//! Compose local and registered desktop media through the same relay contract.
use std::sync::Arc;

use agent_protocol::AgentFuture;
use agent_protocol::DesktopTransport;
use talos_auth::AuthService;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_service::{Actor, DesktopIngress};
use talos_types::{DesktopReservation, DesktopStreamBinding};

use crate::desktop_relay::{guard_transport, DesktopRelay};

pub(crate) struct ApplicationDesktopIngress {
    pub(crate) local: DesktopRelay,
    pub(crate) auth: Arc<dyn AuthService>,
}

impl DesktopIngress for ApplicationDesktopIngress {
    fn reserve<'a>(
        &'a self,
        actor: &'a Actor,
        node_id: String,
        binding: DesktopStreamBinding,
    ) -> AgentFuture<'a, TalosResult<DesktopReservation>> {
        Box::pin(async move {
            if node_id == talos_types::LOCAL_COMPUTER_ID {
                authorize_local(self.auth.as_ref(), actor)?;
                self.local
                    .reserve(actor.user_id.clone(), node_id, binding)
                    .await
            } else {
                Err(remote_desktop_error(actor))
            }
        })
    }

    fn cancel<'a>(
        &'a self,
        actor: &'a Actor,
        node_id: String,
        stream_id: String,
        ticket: String,
    ) -> AgentFuture<'a, TalosResult<()>> {
        Box::pin(async move {
            if node_id == talos_types::LOCAL_COMPUTER_ID {
                self.local
                    .cancel(&actor.user_id, &node_id, &stream_id, &ticket)
                    .await
            } else {
                Err(remote_desktop_error(actor))
            }
        })
    }

    fn view<'a>(
        &'a self,
        actor: &'a Actor,
        node_id: String,
        stream_id: String,
        ticket: String,
    ) -> AgentFuture<'a, TalosResult<DesktopTransport>> {
        Box::pin(async move {
            if node_id != talos_types::LOCAL_COMPUTER_ID {
                return Err(remote_desktop_error(actor));
            }
            authorize_local(self.auth.as_ref(), actor)?;
            let transport = self
                .local
                .viewer(&actor.user_id, &node_id, &stream_id, &ticket)
                .await?;
            if actor.auth_disabled || actor.request_origin.is_relay_delegated() {
                return Ok(transport);
            }
            let auth = self.auth.clone();
            let actor = actor.clone();
            Ok(guard_transport(transport, move || {
                let auth = auth.clone();
                let actor = actor.clone();
                async move { authorize_local(auth.as_ref(), &actor) }
            }))
        })
    }
}

fn authorize_local(auth: &dyn AuthService, actor: &Actor) -> TalosResult<()> {
    if actor.auth_disabled {
        return Ok(());
    }
    if actor.request_origin.is_relay_delegated() {
        if actor.access_token.is_some() || actor.user_id.trim().is_empty() {
            return Err(denied());
        }
        return Ok(());
    }
    let identity = auth.local_identity(remote_token(actor)?)?;
    if identity.user_id != actor.user_id || identity.auth_disabled {
        return Err(denied());
    }
    Ok(())
}

fn remote_token(actor: &Actor) -> TalosResult<&str> {
    if actor.auth_disabled {
        return Err(denied());
    }
    actor.access_token.as_deref().ok_or_else(|| {
        TalosError::new(
            ErrorCode::Unauthenticated,
            "Sign in before opening a remote desktop.",
        )
    })
}

fn remote_desktop_error(actor: &Actor) -> TalosError {
    if !actor.request_origin.is_relay_delegated() {
        if let Err(error) = remote_token(actor) {
            return error;
        }
    }
    TalosError::new(
        ErrorCode::InvalidRequest,
        "Remote desktop media must use the Connections relay.",
    )
}

fn denied() -> TalosError {
    TalosError::new(
        ErrorCode::PermissionDenied,
        "Desktop media identity is unavailable.",
    )
}

#[cfg(test)]
#[path = "application_desktop_tests.rs"]
mod tests;
