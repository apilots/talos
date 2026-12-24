use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use talos_auth::RequestIdentity;

use super::errors::ApiError;
use super::state::HttpApiState;
use talos_error::ErrorCode;

pub(super) async fn lifecycle_gate_middleware(
    State(state): State<Arc<HttpApiState>>,
    req: axum::extract::Request,
    next: Next,
) -> Result<Response, StatusCode> {
    if req.uri().path() == "/health" {
        return Ok(next.run(req).await);
    }

    if state.lifecycle.is_quiescing_or_later() {
        return Ok(ApiError::new(ErrorCode::ServiceUnavailable).into_response());
    }

    Ok(next.run(req).await)
}

/// Strictly in-process marker attached only when [`auth_middleware`] accepts
/// an authenticated host relay extension. Never populated from HTTP headers.
#[derive(Clone, Copy)]
pub(super) struct RelayDelegatedAuth;

pub(super) async fn auth_middleware(
    State(state): State<Arc<HttpApiState>>,
    mut req: axum::extract::Request,
    next: Next,
) -> Result<Response, StatusCode> {
    req.extensions_mut().remove::<RelayDelegatedAuth>();
    let path = req.uri().path().to_string();
    if is_public_route(path.as_str()) || is_webui_route(path.as_str()) {
        return Ok(next.run(req).await);
    }

    // Only the authenticated Host relay adapter can install this in-process extension.
    // It has already matched this account to its current registration lease owner.
    // Ordinary HTTP callers cannot supply extensions through headers or JSON.
    if let Some(delegated) = req
        .extensions_mut()
        .remove::<talos_app_protocol::relay::RelayRequestIdentity>()
    {
        let actor = delegated.0;
        if actor.auth_disabled || actor.access_token.is_some() || actor.user_id.trim().is_empty() {
            return Ok(ApiError::new(ErrorCode::PermissionDenied).into_response());
        }
        req.extensions_mut().insert(RequestIdentity {
            user_id: actor.user_id,
            username: actor.username,
            role: actor.role,
            user_type: actor.user_type,
            auth_disabled: false,
            access_token: None,
        });
        req.extensions_mut().insert(RelayDelegatedAuth);
        return Ok(next.run(req).await);
    }

    // auth_disabled is used for local/integration testing and bypasses all auth checks.
    if state.auth_disabled {
        req.extensions_mut()
            .insert(RequestIdentity::auth_disabled());
        return Ok(next.run(req).await);
    }

    let token = match req
        .headers()
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
    {
        Some(value) if value.starts_with("Bearer ") => value[7..].to_string(),
        _ => {
            return Ok(ApiError::new(ErrorCode::Unauthenticated).into_response());
        }
    };

    // Account restoration is an explicit authentication operation. Data APIs
    // consume local context and cannot silently wait on Cloud.
    let result = if path == "/v1/user" {
        state.auth_service.verify_access_token(&token).await
    } else {
        state.auth_service.local_identity(&token)
    };
    let auth_result = match result {
        Ok(identity) => identity,
        Err(error) => {
            return Ok(ApiError::from_talos_error(error).into_response());
        }
    };

    req.extensions_mut().insert(auth_result);
    Ok(next.run(req).await)
}

fn is_public_route(path: &str) -> bool {
    path == "/health"
        || path == "/v1/mcp/oauth/callback"
        || path == "/v1/desktop/stream"
        || is_cloud_login_route(path)
}

fn is_webui_route(path: &str) -> bool {
    !path.starts_with("/v1/")
}

fn is_cloud_login_route(path: &str) -> bool {
    matches!(
        path,
        "/v1/auth/login/start" | "/v1/auth/login/status" | "/v1/auth/login/cancel"
    )
}
