use super::product_scope::ProductQuery;
use std::sync::Arc;

use axum::extract::{Extension, Path, State};
use axum::response::Json;
use axum::Json as BodyJson;
use serde_json::{json, Value};
use tokio::signal;

use talos_auth::RequestIdentity;
use talos_types::{
    ConfigGetRequest, ConfigPath, ConfigResponse, ConfigUpdateRequest, ConfigValue, LlmConfig,
    ModelListRequest, ModelListResponse,
};

use super::errors::{ApiError, JsonResponse};
use super::state::HttpApiState;

pub(super) async fn health_handler(State(state): State<Arc<HttpApiState>>) -> Json<Value> {
    Json(json!({
        "status": "healthy",
        "service": "talos-gateway-http",
        "timestamp": chrono::Utc::now().to_rfc3339(),
        "auth_enabled": !state.auth_disabled,
        "cloud_auth_url": state.base_config.cloud.web_base_url,
    }))
}

pub(super) async fn list_models_handler(
    ProductQuery(request): ProductQuery<ModelListRequest>,
    State(state): State<Arc<HttpApiState>>,
    actor: Option<Extension<RequestIdentity>>,
) -> Result<JsonResponse<ModelListResponse>, ApiError> {
    let actor = actor.unwrap_or_else(|| Extension(RequestIdentity::auth_disabled()));
    gateway_http_handler!(@respond state, actor, list_models, request)
}

pub(super) async fn get_llm_handler(
    State(state): State<Arc<HttpApiState>>,
    actor: Option<Extension<RequestIdentity>>,
    ProductQuery(target): ProductQuery<talos_types::WorkspaceInfoRequest>,
) -> Result<JsonResponse<ConfigResponse>, ApiError> {
    let actor = actor.unwrap_or_else(|| Extension(RequestIdentity::auth_disabled()));
    let request = ConfigGetRequest {
        node_id: target.node_id,
        ..Default::default()
    };
    gateway_http_handler!(@respond state, actor, get_config, request)
}

pub(super) async fn get_config_handler(
    State(state): State<Arc<HttpApiState>>,
    actor: Option<Extension<RequestIdentity>>,
    ProductQuery(target): ProductQuery<talos_types::WorkspaceInfoRequest>,
    Path(path): Path<String>,
) -> Result<JsonResponse<ConfigResponse>, ApiError> {
    let actor = actor.unwrap_or_else(|| Extension(RequestIdentity::auth_disabled()));
    let request = ConfigGetRequest {
        node_id: target.node_id,
        path: parse_config_path(&path)?,
    };
    gateway_http_handler!(@respond state, actor, get_config, request)
}

pub(super) async fn put_config_handler(
    State(state): State<Arc<HttpApiState>>,
    actor: Option<Extension<RequestIdentity>>,
    ProductQuery(target): ProductQuery<talos_types::WorkspaceInfoRequest>,
    BodyJson(value): BodyJson<ConfigValue>,
) -> Result<JsonResponse<ConfigResponse>, ApiError> {
    let actor = actor.unwrap_or_else(|| Extension(RequestIdentity::auth_disabled()));
    let request = ConfigUpdateRequest {
        node_id: target.node_id,
        value,
    };
    gateway_http_handler!(@respond state, actor, update_config, request)
}

pub(super) async fn put_llm_handler(
    State(state): State<Arc<HttpApiState>>,
    actor: Option<Extension<RequestIdentity>>,
    ProductQuery(target): ProductQuery<talos_types::WorkspaceInfoRequest>,
    BodyJson(llm): BodyJson<LlmConfig>,
) -> Result<JsonResponse<ConfigResponse>, ApiError> {
    put_config_handler(
        State(state),
        actor,
        ProductQuery(target),
        BodyJson(ConfigValue::Llm(Box::new(llm))),
    )
    .await
}

fn parse_config_path(path: &str) -> Result<ConfigPath, ApiError> {
    match path {
        "llm" => Ok(ConfigPath::Llm),
        "agentProviders" => Ok(ConfigPath::AgentProviders),
        "webSearch" | "web-search" => Ok(ConfigPath::WebSearch),
        "sessionMessageSendPolicy" => Ok(ConfigPath::SessionMessageSendPolicy),
        other => Err(ApiError::from_talos_error(talos_error::TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            format!("unsupported config path: {}", other),
        ))),
    }
}

pub(super) async fn reload_config_handler(
    State(state): State<Arc<HttpApiState>>,
    actor: Option<Extension<RequestIdentity>>,
    ProductQuery(request): ProductQuery<talos_types::ConfigReloadRequest>,
) -> Result<JsonResponse<talos_types::ConfigReloadResponse>, ApiError> {
    let actor = actor.unwrap_or_else(|| Extension(RequestIdentity::auth_disabled()));
    gateway_http_handler!(@respond state, actor, reload_config, request)
}

/// Handle shutdown signals.
pub(super) async fn shutdown_signal() {
    let ctrl_c = async {
        signal::ctrl_c()
            .await
            .expect("Failed to install Ctrl+C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        signal::unix::signal(signal::unix::SignalKind::terminate())
            .expect("Failed to install signal handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}
