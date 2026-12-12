use super::product_scope::ProductJson;
use std::sync::Arc;

use axum::extract::State;
use talos_auth::RequestIdentity;

use super::access::shared_actor;
use super::errors::{api_success, ApiError};
use super::state::HttpApiState;

gateway_rpc_routes! {
    post product_json search_plugins;
    post product_json list_plugins;
    post product_json read_plugin;
    post product_json install_plugin;
    post product_json update_plugin;
    post product_json uninstall_plugin;
    post product_json enable_plugin;
    post product_json disable_plugin;
}

gateway_http_handlers! {
    product_query pub(super) list_plugin_sources_handler => list_plugin_sources;
    product_json pub(super) add_plugin_source_handler => add_plugin_source;
    product_json pub(super) refresh_plugin_source_handler => refresh_plugin_source;
    product_json pub(super) remove_plugin_source_handler => remove_plugin_source;
    product_json pub(super) browser_handler => browser;
    product_query pub(super) list_mcp_servers_handler => list_mcp_servers;
    product_json pub(super) import_mcp_server_handler => import_mcp_server;
    product_json pub(super) read_mcp_authentication_handler => read_mcp_authentication;
    product_json pub(super) update_mcp_credentials_handler => update_mcp_credentials;
}

pub(super) async fn start_mcp_authentication_handler(
    State(state): State<Arc<HttpApiState>>,
    auth: axum::extract::Extension<RequestIdentity>,
    origin: Option<axum::extract::Extension<talos_app_protocol::relay::RelayCallbackOrigin>>,
    ProductJson(request): ProductJson<talos_types::McpAuthenticationStartRequest>,
) -> Result<axum::response::Response, ApiError> {
    use axum::response::IntoResponse;
    let actor = shared_actor(&auth.0);
    let response = state
        .gateway
        .start_mcp_authentication_with_origin(
            &actor,
            request,
            origin.as_ref().map(|value| value.0 .0.as_str()),
        )
        .await
        .map_err(ApiError::from_talos_error)?;
    let mut response = api_success(response).into_response();
    if origin.is_some() {
        response.headers_mut().insert(
            "x-talos-product-operation",
            axum::http::HeaderValue::from_static("mcp-authentication-start"),
        );
    }
    Ok(response)
}
