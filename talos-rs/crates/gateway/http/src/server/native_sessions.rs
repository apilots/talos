use std::sync::Arc;

use axum::{
    extract::{Path, State},
    response::Json,
    Extension,
};
use serde::Deserialize;
use talos_agent_api::{AgentNativeSessionCommand, AgentNativeSessionResult, NativeSessionRequest};
use talos_auth::RequestIdentity;

use super::product_scope::ProductJson;
use super::{
    access::shared_actor,
    errors::{api_success, ApiError, JsonResponse},
    state::HttpApiState,
};

pub(super) async fn create_session_handler(
    State(state): State<Arc<HttpApiState>>,
    actor: Extension<RequestIdentity>,
    ProductJson(request): ProductJson<talos_agent_api::SessionCreateRequest>,
) -> Result<JsonResponse<talos_types::SessionInfo>, ApiError> {
    let result = state
        .gateway
        .create_session(
            &shared_actor(&actor.0),
            talos_types::talos::SessionSource::http(),
            request,
        )
        .await
        .map_err(ApiError::from_talos_error)?;
    Ok(api_success(result))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct NativeSessionBody {
    command: AgentNativeSessionCommand,
}

pub(super) async fn manage_native_session_handler(
    State(state): State<Arc<HttpApiState>>,
    actor: Extension<RequestIdentity>,
    Path(session_id): Path<String>,
    Json(body): Json<NativeSessionBody>,
) -> Result<JsonResponse<AgentNativeSessionResult>, ApiError> {
    let result = state
        .gateway
        .manage_native_session(
            &shared_actor(&actor.0),
            NativeSessionRequest {
                session_id,
                command: body.command,
            },
        )
        .await
        .map_err(ApiError::from_talos_error)?;
    Ok(api_success(result))
}
