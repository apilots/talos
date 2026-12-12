//! Server-coordinated Agent management preserves authoritative public identities.
use super::{
    errors::{ApiError, JsonResponse},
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

gateway_http_handlers! {
    path pub(super) providers => list_agent_providers [node_id];
    query pub(super) list => list_agents;
    json pub(super) create => create_agent;
}

pub(super) fn routes() -> axum::Router<Arc<HttpApiState>> {
    axum::Router::new()
        .route("/v1/computers/:node_id/agent-providers", get(providers))
        .route("/v1/agents", get(list).post(create))
        .route("/v1/agents/:agent_id", get(read).put(update).delete(delete))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReadQuery {
    node_id: String,
}
async fn read(
    State(state): State<Arc<HttpApiState>>,
    actor: Extension<RequestIdentity>,
    Path(agent_id): Path<String>,
    Query(query): Query<ReadQuery>,
) -> Result<JsonResponse<PersonalAgentInfo>, ApiError> {
    let request = AgentReadRequest {
        agent_ref: AgentRef {
            node_id: query.node_id,
            agent_id,
        },
    };
    gateway_http_handler!(@respond state, actor, read_agent, request)
}
async fn update(
    State(state): State<Arc<HttpApiState>>,
    actor: Extension<RequestIdentity>,
    Path(agent_id): Path<String>,
    Json(request): Json<AgentUpdateRequest>,
) -> Result<JsonResponse<PersonalAgentInfo>, ApiError> {
    require_path(&agent_id, &request.agent_ref)?;
    gateway_http_handler!(@respond state, actor, update_agent, request)
}
async fn delete(
    State(state): State<Arc<HttpApiState>>,
    actor: Extension<RequestIdentity>,
    Path(agent_id): Path<String>,
    Json(request): Json<AgentDeleteRequest>,
) -> Result<JsonResponse<AgentDeleteResponse>, ApiError> {
    require_path(&agent_id, &request.agent_ref)?;
    gateway_http_handler!(@respond state, actor, delete_agent, request)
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
