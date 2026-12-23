use talos_auth::RequestIdentity;
use talos_service::Actor;

pub(super) fn shared_actor(actor: &RequestIdentity) -> Actor {
    let shared = Actor::regular(actor.user_id.clone())
        .with_username(actor.username.clone())
        .with_role(actor.role)
        .with_user_type(actor.user_type)
        .with_auth_disabled(actor.auth_disabled)
        .with_request_origin(talos_auth::ProductRequestOrigin::RemoteProduct);
    match actor.access_token.clone() {
        Some(token) => shared.with_access_token(token),
        None => shared,
    }
}

pub(super) fn delegated_actor(
    actor: &RequestIdentity,
    relay_delegated: Option<&super::auth::RelayDelegatedAuth>,
) -> Actor {
    let shared = shared_actor(actor);
    if relay_delegated.is_some() && !actor.auth_disabled && actor.access_token.is_none() {
        shared.with_request_origin(talos_auth::ProductRequestOrigin::RelayDelegated)
    } else {
        shared
    }
}

pub(super) fn selected_delegated_actor(
    identity: &RequestIdentity,
    scope: Option<&super::product_routing::SelectedComputer>,
    relay_delegated: Option<&super::auth::RelayDelegatedAuth>,
) -> Actor {
    let mut actor = delegated_actor(identity, relay_delegated);
    actor.selected_computer = scope.map(|scope| scope.computer_id.clone());
    actor
}

#[allow(dead_code)]
pub(super) fn selected_actor(
    identity: &RequestIdentity,
    scope: Option<&super::product_routing::SelectedComputer>,
) -> Actor {
    selected_delegated_actor(identity, scope, None)
}

pub(super) struct SelectedActor(pub Actor);

#[axum::async_trait]
impl<S: Send + Sync> axum::extract::FromRequestParts<S> for SelectedActor {
    type Rejection = super::errors::ApiError;
    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _: &S,
    ) -> Result<Self, Self::Rejection> {
        let identity = parts
            .extensions
            .get::<RequestIdentity>()
            .ok_or_else(|| super::errors::ApiError::new(talos_error::ErrorCode::Unauthenticated))?;
        Ok(Self(selected_delegated_actor(
            identity,
            parts.extensions.get(),
            parts.extensions.get::<super::auth::RelayDelegatedAuth>(),
        )))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn http_actors_always_have_server_assigned_remote_product_origin() {
        let identity = talos_auth::RequestIdentity::auth_disabled();
        assert_eq!(
            super::shared_actor(&identity).request_origin,
            talos_auth::ProductRequestOrigin::RemoteProduct
        );
        assert_eq!(
            super::delegated_actor(&identity, Some(&super::super::auth::RelayDelegatedAuth))
                .request_origin,
            talos_auth::ProductRequestOrigin::RemoteProduct
        );
        let relay_identity = talos_auth::RequestIdentity {
            user_id: "alice".into(),
            username: None,
            role: talos_auth::UserRole::User,
            user_type: talos_auth::UserType::Free,
            auth_disabled: false,
            access_token: None,
        };
        assert_eq!(
            super::delegated_actor(
                &relay_identity,
                Some(&super::super::auth::RelayDelegatedAuth)
            )
            .request_origin,
            talos_auth::ProductRequestOrigin::RelayDelegated
        );
    }
}
