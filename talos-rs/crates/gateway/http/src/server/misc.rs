use super::request_scope::ProductQuery;
use std::sync::Arc;

use axum::extract::{Extension, Path, State};
use axum::response::Json;
use axum::Json as BodyJson;
use serde_json::{json, Value};
use tokio::signal;

use talos_auth::RequestIdentity;
use talos_types::{
    ConfigGetRequest, ConfigPath, ConfigResponse, ConfigUpdateRequest, ConfigValue, LlmConfig,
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

gateway_http_handlers! {
    optional_actor pub(super) list_models_handler => list_models;
    optional_actor pub(super) reload_config_handler => reload_config;
}

macro_rules! config_handler {
    ($name:ident, $gw:ident, $target:ident $(, $ext:ident($arg:ident) : $ty:ty)? => $req:expr) => {
        pub(super) async fn $name(
            State(state): State<Arc<HttpApiState>>,
            actor: Option<Extension<RequestIdentity>>,
            ProductQuery($target): ProductQuery<talos_types::WorkspaceInfoRequest>,
            $($ext($arg): $ext<$ty>,)?
        ) -> Result<JsonResponse<ConfigResponse>, ApiError> {
            let request = $req;
            gateway_http_handler!(@respond_opt state, actor, $gw, request)
        }
    };
}

config_handler!(get_llm_handler, get_config, target => ConfigGetRequest {
    node_id: target.node_id,
    ..Default::default()
});
config_handler!(get_config_handler, get_config, target, Path(path): String => ConfigGetRequest {
    node_id: target.node_id,
    path: parse_config_path(&path)?,
});
config_handler!(put_config_handler, update_config, target, BodyJson(value): ConfigValue => ConfigUpdateRequest {
    node_id: target.node_id,
    value,
});
config_handler!(put_llm_handler, update_config, target, BodyJson(llm): LlmConfig => ConfigUpdateRequest {
    node_id: target.node_id,
    value: ConfigValue::Llm(Box::new(llm)),
});

fn parse_config_path(path: &str) -> Result<ConfigPath, ApiError> {
    match path {
        "llm" => Ok(ConfigPath::Llm),
        "agentProviders" => Ok(ConfigPath::AgentProviders),
        "webSearch" | "web-search" => Ok(ConfigPath::WebSearch),
        "sessionMessageSendPolicy" => Ok(ConfigPath::SessionMessageSendPolicy),
        "browser" => Ok(ConfigPath::Browser),
        "git" => Ok(ConfigPath::Git),
        "worktree" => Ok(ConfigPath::Worktree),
        other => Err(ApiError::from_talos_error(talos_error::TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            format!("unsupported config path: {}", other),
        ))),
    }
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
