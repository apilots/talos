//! Typed product dispatch for native clients, sharing the existing application adapter.
use super::{
    access::selected_delegated_actor,
    auth::RelayDelegatedAuth,
    errors::{api_success, ApiError},
    state::HttpApiState,
};
use axum::extract::{Extension, State};
use axum::http::HeaderMap;
use axum::Json;
use std::sync::Arc;
use talos_app_protocol::requests::{ClientRequest, ClientRequestParams};
use talos_app_server::{AppServerApplication, TalosApplicationAdapter};
use talos_auth::RequestIdentity;

pub(super) async fn dispatch(
    State(state): State<Arc<HttpApiState>>,
    Extension(identity): Extension<RequestIdentity>,
    delegated: Option<Extension<RelayDelegatedAuth>>,
    headers: HeaderMap,
    origin: Option<Extension<talos_app_protocol::relay::RelayCallbackOrigin>>,
    scope: Option<Extension<super::product_routing::SelectedComputer>>,
    Json(mut params): Json<ClientRequestParams>,
) -> Result<axum::response::Response, ApiError> {
    use axum::response::IntoResponse;
    if let Some(Extension(scope)) = &scope {
        params
            .bind_computer_target_from_alias(&scope.computer_id, scope.requested_alias.as_deref())
            .map_err(ApiError::from_talos_error)?;
    }
    let actor = selected_delegated_actor(
        &identity,
        scope.as_deref(),
        delegated.as_ref().map(|ext| &ext.0),
    );
    let params = match (origin.as_ref(), params) {
        (Some(_), ClientRequestParams::McpAuthenticationStart(request)) => {
            return super::plugin::start_mcp_authentication_handler(
                State(state),
                Extension(identity),
                origin,
                super::product_scope::ProductJson(request),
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
    let preview = matches!(params, ClientRequestParams::FilePreviewPrepare(_));
    let desktop_open = matches!(params, ClientRequestParams::DesktopOpen(_));
    let method = params.method();
    let adapter = TalosApplicationAdapter::new(
        state.app.clone(),
        state.base_config.agent.timeline_replay_batch_size,
    );
    let response = adapter
        .dispatch(
            &actor,
            ClientRequest {
                computer_id: None,
                method,
                params,
            },
        )
        .await
        .map_err(|error| ApiError::from_talos_error(error.into()))?;
    let mut response = api_success(response.body).into_response();
    if preview {
        response.headers_mut().insert(
            "x-talos-product-operation",
            axum::http::HeaderValue::from_static("file-preview-prepare"),
        );
    } else if desktop_open {
        response.headers_mut().insert(
            "x-talos-product-operation",
            axum::http::HeaderValue::from_static("desktop-open"),
        );
    }
    Ok(response)
}
