//! Typed product dispatch for native clients, sharing the existing application adapter.
use super::{
    access::selected_actor,
    errors::{api_success, ApiError},
    state::HttpApiState,
};
use axum::extract::{Extension, State};
use axum::Json;
use std::sync::Arc;
use talos_app_protocol::requests::{ClientRequest, ClientRequestParams};
use talos_app_server::{AppServerApplication, TalosApplicationAdapter};
use talos_auth::RequestIdentity;

pub(super) async fn dispatch(
    State(state): State<Arc<HttpApiState>>,
    Extension(identity): Extension<RequestIdentity>,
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
        (_, params) => params,
    };
    let preview = matches!(params, ClientRequestParams::FilePreviewPrepare(_));
    let desktop_open = matches!(params, ClientRequestParams::DesktopStreamOpen(_));
    let method = params.method();
    let adapter = TalosApplicationAdapter::new(
        state.app.clone(),
        state.base_config.agent.timeline_replay_batch_size,
    );
    let response = adapter
        .dispatch(
            &selected_actor(&identity, scope.as_deref()),
            ClientRequest {
                computer_id: None,
                method,
                params,
            },
        )
        .await
        .map_err(|error| ApiError::from_talos_error(error.into()))?;
    let mut response = api_success(response.body).into_response();
    if preview && origin.is_some() {
        response.headers_mut().insert(
            "x-talos-product-operation",
            axum::http::HeaderValue::from_static("file-preview-prepare"),
        );
    } else if desktop_open && origin.is_some() {
        response.headers_mut().insert(
            "x-talos-product-operation",
            axum::http::HeaderValue::from_static("desktop-open"),
        );
    }
    Ok(response)
}
