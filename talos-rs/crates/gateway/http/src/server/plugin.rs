use super::request_scope::ProductJson;
use std::sync::Arc;

use axum::extract::State;
use talos_auth::RequestIdentity;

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

pub(super) async fn start_mcp_authentication_response(
    state: &HttpApiState,
    actor: &talos_auth::Actor,
    origin: Option<&talos_app_protocol::relay::RelayCallbackOrigin>,
    binding: Option<talos_gateway::McpCallbackBinding>,
    request: talos_types::McpAuthenticationStartRequest,
) -> Result<axum::response::Response, ApiError> {
    use axum::response::IntoResponse;
    let result = state
        .gateway
        .start_mcp_authentication_with_origin(
            actor,
            request,
            origin.map(|value| value.0.as_str()),
            binding,
        )
        .await
        .map_err(ApiError::from_talos_error)?;
    let registration = if origin.is_some() {
        Some(
            talos_app_protocol::relay::RelayRouteRegistration::from_mcp_oauth(&result)
                .map_err(ApiError::from_talos_error)?,
        )
    } else {
        None
    };
    let mut response = api_success(result).into_response();
    if let Some(registration) = registration {
        response.extensions_mut().insert(registration);
    }
    Ok(response)
}

pub(super) async fn start_mcp_authentication_handler(
    State(state): State<Arc<HttpApiState>>,
    auth: axum::extract::Extension<RequestIdentity>,
    delegated: Option<axum::extract::Extension<super::auth::RelayDelegatedAuth>>,
    origin: Option<axum::extract::Extension<talos_app_protocol::relay::RelayCallbackOrigin>>,
    scope: Option<axum::extract::Extension<super::computer_routing::SelectedComputer>>,
    binding: Option<axum::Extension<talos_gateway::McpCallbackBinding>>,
    ProductJson(request): ProductJson<talos_types::McpAuthenticationStartRequest>,
) -> Result<axum::response::Response, ApiError> {
    let actor = super::access::selected_delegated_actor(
        &auth.0,
        scope.as_deref(),
        delegated.as_ref().map(|ext| &ext.0),
    );
    start_mcp_authentication_response(
        &state,
        &actor,
        origin.as_deref(),
        binding.map(|b| b.0),
        request,
    )
    .await
}
