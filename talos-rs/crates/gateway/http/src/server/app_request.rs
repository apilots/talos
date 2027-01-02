//! Typed product dispatch for native clients, sharing the existing application adapter.
use super::{
    access::selected_delegated_actor,
    auth::RelayDelegatedAuth,
    errors::{api_success, ApiError},
    state::HttpApiState,
};
use axum::async_trait;
use axum::extract::{FromRequestParts, State};
use axum::http::request::Parts;
use axum::http::HeaderMap;
use axum::Json;
use std::sync::Arc;
use talos_app_protocol::requests::{ClientRequest, ClientRequestParams};
use talos_app_server::{AppServerApplication, TalosApplicationAdapter};
use talos_auth::RequestIdentity;

impl super::HttpServer {
    /// Only the local CLI allowlist is reachable on the profile listener.
    /// Install the login check in-process so headers cannot switch auth modes.
    pub fn local_router(&self) -> axum::Router {
        self.build_router(true)
    }

    /// Profile-local router for a Talos Server host, permitting its ephemeral
    /// system bearer only for artifact publication and Session worktree management.
    pub fn local_server_router(
        &self,
        host_id: impl Into<String>,
        system_token: super::auth::SystemToken,
    ) -> axum::Router {
        self.local_router()
            .layer(axum::Extension(super::auth::LocalSystemAuth::new(
                host_id,
                system_token,
            )))
    }
}

pub(super) struct DispatchContext {
    identity: RequestIdentity,
    access: Option<talos_app_protocol::relay::AccessScope>,
    viewer_issuer: Option<super::desktop::TicketIssuer>,
    binding: Option<talos_gateway::McpCallbackBinding>,
    delegated: Option<RelayDelegatedAuth>,
    callback_origin: Option<talos_app_protocol::relay::RelayCallbackOrigin>,
    preview_origin: Option<talos_app_protocol::relay::RelayPreviewOrigin>,
    scope: Option<super::computer_routing::SelectedComputer>,
}

#[async_trait]
impl<S: Send + Sync> FromRequestParts<S> for DispatchContext {
    type Rejection = axum::http::StatusCode;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let identity = parts
            .extensions
            .get::<RequestIdentity>()
            .cloned()
            .ok_or(axum::http::StatusCode::INTERNAL_SERVER_ERROR)?;
        Ok(Self {
            identity,
            access: parts.extensions.get().copied(),
            viewer_issuer: parts.extensions.get().cloned(),
            binding: parts.extensions.get().cloned(),
            delegated: parts.extensions.get::<RelayDelegatedAuth>().copied(),
            callback_origin: parts
                .extensions
                .get::<talos_app_protocol::relay::RelayCallbackOrigin>()
                .cloned(),
            preview_origin: parts
                .extensions
                .get::<talos_app_protocol::relay::RelayPreviewOrigin>()
                .cloned(),
            scope: parts
                .extensions
                .get::<super::computer_routing::SelectedComputer>()
                .cloned(),
        })
    }
}

pub(super) async fn dispatch(
    State(state): State<Arc<HttpApiState>>,
    ctx: DispatchContext,
    headers: HeaderMap,
    Json(mut params): Json<ClientRequestParams>,
) -> Result<axum::response::Response, ApiError> {
    use axum::response::IntoResponse;
    if ctx.delegated.is_some() && !super::remote_product::allows_rpc(params.method()) {
        return Err(ApiError::new(talos_error::ErrorCode::PermissionDenied));
    }
    if let Some(scope) = &ctx.scope {
        params
            .bind_computer_target_from_alias(&scope.computer_id, scope.requested_alias.as_deref())
            .map_err(ApiError::from_talos_error)?;
    }
    let actor = selected_delegated_actor(&ctx.identity, ctx.scope.as_ref(), ctx.delegated.as_ref());
    let params = match (ctx.callback_origin.as_ref(), params) {
        (Some(origin), ClientRequestParams::McpAuthenticationStart(request)) => {
            return super::plugin::start_mcp_authentication_response(
                &state,
                &actor,
                Some(origin),
                ctx.binding,
                request,
            )
            .await;
        }
        (_, ClientRequestParams::DesktopOpen(request)) => {
            return super::desktop::open_desktop_response(
                &state,
                &actor,
                ctx.delegated.is_some(),
                ctx.viewer_issuer,
                request,
            )
            .await;
        }
        (_, ClientRequestParams::FilePreviewPrepare(request)) => {
            return super::file_preview::prepare_file_preview_response(
                &state,
                &actor,
                ctx.delegated.is_some(),
                ctx.preview_origin.as_ref(),
                ctx.scope.as_ref(),
                ctx.access,
                request,
            )
            .await;
        }
        (_, ClientRequestParams::FilePreviewRead(request)) => {
            return super::file_preview::read(
                State(state),
                super::access::SelectedActor(actor),
                ctx.access.map(axum::Extension),
                Json(request),
            )
            .await;
        }
        (_, ClientRequestParams::FilePreviewClose(request)) => {
            return super::file_preview::close(
                State(state),
                super::access::SelectedActor(actor),
                ctx.access.map(axum::Extension),
                Json(request),
            )
            .await;
        }
        (_, ClientRequestParams::TurnStart(request)) => {
            let idempotency_key = super::messages::start_turn_idempotency_key(
                &headers,
                request.client_request_id.clone(),
            )?;
            let ack = state
                .gateway
                .start_turn(
                    &actor,
                    talos_types::talos::SessionSource::http(),
                    request,
                    idempotency_key,
                )
                .await
                .map_err(ApiError::from_talos_error)?;
            return Ok(api_success(ack).into_response());
        }
        (_, params) => params,
    };
    let method = params.method();
    let adapter = TalosApplicationAdapter::new(
        state.gateway.clone(),
        state.base_config.agent.timeline_replay_batch_size,
    );
    let response = Box::pin(adapter.dispatch(
        &actor,
        ClientRequest {
            computer_id: None,
            method,
            params,
        },
    ))
    .await
    .map_err(|error| ApiError::from_talos_error(error.into()))?;
    Ok(api_success(response.body).into_response())
}
