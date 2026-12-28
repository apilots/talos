use std::fmt::{self, Write as _};
use std::sync::Arc;

use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use subtle::ConstantTimeEq;

use talos_auth::RequestIdentity;

use super::errors::ApiError;
use super::state::HttpApiState;
use talos_error::{ErrorCode, TalosError, TalosResult};

const SYSTEM_TOKEN_RANDOM_BYTES: usize = 32;

/// Ephemeral Server-only system bearer credential for allowlisted private Gateway operations.
#[derive(Clone)]
pub struct SystemToken(Arc<str>);

impl SystemToken {
    pub const PREFIX: &'static str = "talos_sys_";

    pub fn generate() -> TalosResult<Self> {
        let mut bytes = [0u8; SYSTEM_TOKEN_RANDOM_BYTES];
        getrandom::getrandom(&mut bytes).map_err(|error| {
            TalosError::internal_with_source("Generate local system token.", error)
        })?;
        let mut token = String::with_capacity(Self::PREFIX.len() + bytes.len() * 2);
        token.push_str(Self::PREFIX);
        for byte in bytes {
            let _ = write!(&mut token, "{byte:02x}");
        }
        Ok(Self(Arc::from(token)))
    }

    pub fn expose_secret(&self) -> &str {
        &self.0
    }

    pub fn matches(&self, candidate: &str) -> bool {
        candidate.starts_with(Self::PREFIX)
            && bool::from(self.0.as_bytes().ct_eq(candidate.as_bytes()))
    }
}

impl fmt::Debug for SystemToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SystemToken([REDACTED])")
    }
}

/// Strictly in-process Server-only configuration attached by `local_server_router`.
#[derive(Clone)]
pub(super) struct LocalSystemAuth {
    host_id: Arc<str>,
    token: SystemToken,
}

impl LocalSystemAuth {
    pub(super) fn new(host_id: impl Into<String>, token: SystemToken) -> Self {
        Self {
            host_id: Arc::from(host_id.into()),
            token,
        }
    }
}

/// Strictly in-process marker attached only when `auth_middleware` authenticates
/// the issuing Server's ephemeral bearer on an allowlisted private route.
#[derive(Clone)]
pub(super) struct LocalSystemPrincipal {
    pub(super) host_id: Arc<str>,
}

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

#[derive(Clone, Copy)]
pub(super) struct LocalAttachment;

async fn attached_user(
    state: &HttpApiState,
    token: &str,
) -> talos_error::TalosResult<RequestIdentity> {
    use talos_auth::CloudSessionCache;
    let home = state.base_config.talos_paths().talos_home;
    let candidate = tokio::task::spawn_blocking(move || {
        CloudSessionCache::for_talos_home(home).load_candidate(CloudSessionCache::now_ms())
    })
    .await
    .map_err(|e| talos_error::TalosError::internal_with_source("Read local login.", e))??;
    let denied = || {
        talos_error::TalosError::new(ErrorCode::Unauthenticated, "Sign in to this Talos profile.")
    };
    let login = candidate
        .filter(|login| {
            login.access_token == token
                && !token.is_empty()
                && login.cloud_api_base_url.trim_end_matches('/')
                    == state.base_config.cloud.api_base_url.trim_end_matches('/')
        })
        .ok_or_else(denied)?;
    // The snapshot selects the credential. Only the host's AuthService grants identity.
    let identity = state.auth_service.verify_access_token(token).await?;
    if identity.auth_disabled
        || identity.user_id.is_empty()
        || identity.user_id != login.user.user_id
    {
        return Err(denied());
    }
    Ok(identity)
}

pub(super) async fn auth_middleware(
    State(state): State<Arc<HttpApiState>>,
    mut req: axum::extract::Request,
    next: Next,
) -> Result<Response, StatusCode> {
    req.extensions_mut().remove::<RelayDelegatedAuth>();
    req.extensions_mut().remove::<LocalSystemPrincipal>();
    let local_attachment = req.extensions_mut().remove::<LocalAttachment>();
    let local_system_auth = req.extensions_mut().remove::<LocalSystemAuth>();
    let path = req.uri().path().to_string();
    if is_public_route(path.as_str()) || is_webui_route(path.as_str()) {
        return Ok(next.run(req).await);
    }

    // Private admission always verifies a caller, even if the public Server allows open access.
    if local_attachment.is_some() {
        if has_system_bearer_prefix(req.headers()) {
            let authorized = local_system_auth.filter(|auth| {
                req.method() == Method::POST
                    && matches!(path.as_str(), "/v1/artifacts" | "/v1/git/worktree/manage")
                    && !auth.host_id.trim().is_empty()
                    && bearer_token(req.headers()).is_some_and(|token| auth.token.matches(token))
            });
            let Some(system_auth) = authorized else {
                return Ok(ApiError::new(ErrorCode::Unauthenticated).into_response());
            };
            if req.headers().contains_key("x-talos-computer")
                || req.headers().contains_key("x-talos-source-peer")
            {
                return Ok(ApiError::from_talos_error(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "System requests cannot select a Computer.",
                ))
                .into_response());
            }
            req.headers_mut().remove(axum::http::header::AUTHORIZATION);
            req.extensions_mut().insert(LocalSystemPrincipal {
                host_id: system_auth.host_id,
            });
            return Ok(next.run(req).await);
        }
        let token = bearer_token(req.headers()).unwrap_or_default();
        match attached_user(&state, token).await {
            Ok(identity) => {
                req.extensions_mut().insert(identity);
            }
            Err(error) => return Ok(ApiError::from_talos_error(error).into_response()),
        }
        return Ok(next.run(req).await);
    }

    // Never accept system credentials on public listeners, Relay, or open-auth mode.
    if has_system_bearer_prefix(req.headers()) {
        return Ok(ApiError::new(ErrorCode::Unauthenticated).into_response());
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

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
}

fn has_system_bearer_prefix(headers: &HeaderMap) -> bool {
    headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split_once(' '))
        .is_some_and(|(scheme, token)| {
            scheme.eq_ignore_ascii_case("bearer") && token.starts_with(SystemToken::PREFIX)
        })
}

fn is_cloud_login_route(path: &str) -> bool {
    matches!(
        path,
        "/v1/auth/login/start" | "/v1/auth/login/status" | "/v1/auth/login/cancel"
    )
}

#[cfg(test)]
#[path = "auth_tests.rs"]
mod tests;
