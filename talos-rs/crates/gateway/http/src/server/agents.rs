//! Server-coordinated Agent management preserves authoritative public identities.
use super::{
    access::shared_actor,
    errors::{api_success, ApiError, JsonResponse},
    state::HttpApiState,
};
use axum::{
    extract::{Extension, Path, Query, State},
    routing::get,
    Json,
};
use serde::Deserialize;
use std::sync::Arc;
use talos_auth::RequestIdentity;
use talos_types::*;

pub(super) fn routes() -> axum::Router<Arc<HttpApiState>> {
    axum::Router::new()
        .route("/v1/computers/:node_id/agent-providers", get(providers))
        .route("/v1/agents", get(list).post(create))
        .route("/v1/agents/:agent_id", get(read).put(update).delete(delete))
}

async fn providers(
    State(state): State<Arc<HttpApiState>>,
    Extension(identity): Extension<RequestIdentity>,
    Path(node_id): Path<String>,
) -> Result<JsonResponse<AgentProviderListResponse>, ApiError> {
    state
        .gateway
        .list_agent_providers(&shared_actor(&identity), GetNodeRequest { node_id })
        .await
        .map(api_success)
        .map_err(ApiError::from_talos_error)
}

async fn list(
    State(state): State<Arc<HttpApiState>>,
    Extension(identity): Extension<RequestIdentity>,
    Query(request): Query<AgentListRequest>,
) -> Result<JsonResponse<AgentListResponse>, ApiError> {
    state
        .gateway
        .list_agents(&shared_actor(&identity), request)
        .await
        .map(api_success)
        .map_err(ApiError::from_talos_error)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReadQuery {
    node_id: String,
}
async fn read(
    State(state): State<Arc<HttpApiState>>,
    Extension(identity): Extension<RequestIdentity>,
    Path(agent_id): Path<String>,
    Query(query): Query<ReadQuery>,
) -> Result<JsonResponse<PersonalAgentInfo>, ApiError> {
    let request = AgentReadRequest {
        agent_ref: AgentRef {
            node_id: query.node_id,
            agent_id,
        },
    };
    state
        .gateway
        .read_agent(&shared_actor(&identity), request)
        .await
        .map(api_success)
        .map_err(ApiError::from_talos_error)
}
async fn create(
    State(state): State<Arc<HttpApiState>>,
    Extension(identity): Extension<RequestIdentity>,
    Json(request): Json<AgentCreateRequest>,
) -> Result<JsonResponse<PersonalAgentInfo>, ApiError> {
    state
        .gateway
        .create_agent(&shared_actor(&identity), request)
        .await
        .map(api_success)
        .map_err(ApiError::from_talos_error)
}
async fn update(
    State(state): State<Arc<HttpApiState>>,
    Extension(identity): Extension<RequestIdentity>,
    Path(agent_id): Path<String>,
    Json(request): Json<AgentUpdateRequest>,
) -> Result<JsonResponse<PersonalAgentInfo>, ApiError> {
    require_path(&agent_id, &request.agent_ref)?;
    state
        .gateway
        .update_agent(&shared_actor(&identity), request)
        .await
        .map(api_success)
        .map_err(ApiError::from_talos_error)
}
async fn delete(
    State(state): State<Arc<HttpApiState>>,
    Extension(identity): Extension<RequestIdentity>,
    Path(agent_id): Path<String>,
    Json(request): Json<AgentDeleteRequest>,
) -> Result<JsonResponse<AgentDeleteResponse>, ApiError> {
    require_path(&agent_id, &request.agent_ref)?;
    state
        .gateway
        .delete_agent(&shared_actor(&identity), request)
        .await
        .map(api_success)
        .map_err(ApiError::from_talos_error)
}
fn require_path(agent_id: &str, target: &AgentRef) -> Result<(), ApiError> {
    if target.agent_id != agent_id {
        return Err(ApiError::from_talos_error(talos_error::TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "Agent path does not match the request identity.",
        )));
    }
    Ok(())
}
