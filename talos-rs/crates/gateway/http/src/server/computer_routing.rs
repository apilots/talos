//! Optional target routing after authentication, before product handlers.
use super::{access::shared_actor, errors::ApiError, state::HttpApiState};
use axum::{
    extract::{Request, State},
    middleware::Next,
    response::{IntoResponse, Response},
};
use std::{future::Future, pin::Pin, sync::Arc};
use talos_auth::RequestIdentity;
use talos_error::{ErrorCode, TalosError, TalosResult};

/// Authenticated product scope resolved before typed business dispatch.
#[derive(Clone)]
pub struct SelectedComputer {
    pub computer_id: String,
    pub requested_alias: Option<String>,
}

impl SelectedComputer {
    /// Local records use the embedded binding. Only this caller's authorized
    /// Computer identity may also be used in a typed request.
    pub(super) fn bind_local_alias(&mut self, local: Option<&str>) {
        if local == Some(self.computer_id.as_str())
            && self.computer_id != talos_types::LOCAL_COMPUTER_ID
        {
            self.requested_alias = Some(std::mem::replace(
                &mut self.computer_id,
                talos_types::LOCAL_COMPUTER_ID.into(),
            ));
        }
    }
}

pub enum ProductRoute {
    Local(Request),
    Remote(Response),
}

pub type ProductRouteFuture<'a> =
    Pin<Box<dyn Future<Output = TalosResult<ProductRoute>> + Send + 'a>>;

/// Host composition supplies account-authorized target routing. Implementations must
/// keep personal content transient and preserve request cancellation/backpressure.
pub trait ProductRequestRouter: Send + Sync {
    /// Resource-origin callers possess only the Host's opaque preview lease.
    /// Implementations must restrict this path to read-only preview delivery.
    fn preview<'a>(&'a self, _computer_id: String, _request: Request) -> ProductRouteFuture<'a> {
        Box::pin(async {
            Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Personal preview relay is not assembled.",
            ))
        })
    }
    fn route<'a>(
        &'a self,
        actor: talos_auth::Actor,
        computer_id: String,
        request: Request,
    ) -> ProductRouteFuture<'a>;
}

pub(super) async fn route_computer_request(
    State(state): State<Arc<HttpApiState>>,
    mut request: Request,
    next: Next,
) -> Response {
    // Reject retired routing hints before an unscoped request can reach embedded.
    if request.headers().contains_key("x-talos-source-peer") {
        return ApiError::new(ErrorCode::InvalidRequest).into_response();
    }
    if request
        .extensions()
        .get::<super::auth::SystemArtifactPrincipal>()
        .is_some()
    {
        if request.headers().contains_key("x-talos-computer") {
            return ApiError::from_talos_error(TalosError::new(
                ErrorCode::InvalidRequest,
                "System requests cannot select a Computer.",
            ))
            .into_response();
        }
        return next.run(request).await;
    }
    let Some(header) = request.headers_mut().remove("x-talos-computer") else {
        return next.run(request).await;
    };
    let target = match header.to_str() {
        Ok(target) if !target.trim().is_empty() && target.len() <= 128 => target.to_owned(),
        _ => {
            return ApiError::from_talos_error(TalosError::new(
                ErrorCode::InvalidRequest,
                "Product routing identity is invalid.",
            ))
            .into_response()
        }
    };
    if central_route(request.uri().path()) {
        return next.run(request).await;
    }
    let Some(identity) = request.extensions().get::<RequestIdentity>() else {
        return ApiError::new(ErrorCode::Unauthenticated).into_response();
    };
    let actor = shared_actor(identity);
    request.extensions_mut().insert(SelectedComputer {
        computer_id: target.clone(),
        requested_alias: None,
    });
    if target == talos_types::LOCAL_COMPUTER_ID {
        return next.run(request).await;
    }
    let Some(router) = &state.computer_router else {
        return ApiError::from_talos_error(TalosError::new(
            ErrorCode::ServiceUnavailable,
            "Remote product routing is not assembled in this product",
        ))
        .into_response();
    };
    match router.route(actor.clone(), target, request).await {
        Ok(ProductRoute::Local(mut request)) => {
            if let Some(scope) = request.extensions_mut().get_mut::<SelectedComputer>() {
                let local = match state.gateway.local_computer(&actor).await {
                    Ok(local) => local,
                    Err(error) => return ApiError::from_talos_error(error).into_response(),
                };
                scope.bind_local_alias(local.node_id.as_deref());
            }
            next.run(request).await
        }
        Ok(ProductRoute::Remote(response)) => response,
        Err(error) => ApiError::from_talos_error(error).into_response(),
    }
}

fn central_route(path: &str) -> bool {
    path == "/health"
        || path == "/v1/user"
        || path.starts_with("/v1/auth/")
        || (path.starts_with("/v1/computers") && !path.ends_with("/agent-providers"))
        || path == "/v1/desktop/stream"
        || !path.starts_with("/v1/")
}
