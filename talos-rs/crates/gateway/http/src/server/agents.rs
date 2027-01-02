//! Server-coordinated Agent management preserves authoritative public identities.
use super::access::SelectedActor;
use super::{
    errors::{ApiError, JsonResponse},
    state::HttpApiState,
};
use axum::{
    extract::{Path, Query, State},
    routing::{get, post},
    Json,
};
use serde::Deserialize;
use std::sync::Arc;
use talos_types::*;

gateway_http_handlers! {
    path pub(super) providers => list_agent_providers [node_id];
    query pub(super) account_status => agent_provider_account_status;
    query pub(super) list_teams => list_agent_teams;
    json pub(super) create_team => create_agent_team;
    query pub(super) list => list_agents;
    json pub(super) create => create_agent;
}

pub(super) fn routes() -> axum::Router<Arc<HttpApiState>> {
    axum::Router::new()
        .route("/v1/computers/:node_id/agent-providers", get(providers))
        .route("/v1/agent-providers/account-status", get(account_status))
        .route("/v1/agent-teams", get(list_teams).post(create_team))
        .route("/v1/agents", get(list).post(create))
        .route("/v1/agents/:agent_id", get(read).put(update).delete(delete))
        .route("/v1/agents/:agent_id/handoff", axum::routing::post(handoff))
        .route("/v1/agents/:agent_id/merge", axum::routing::post(merge))
        .route(
            "/v1/agents/:agent_id/move-team",
            axum::routing::post(move_team),
        )
        .route("/v1/agents/:agent_id/send", post(send))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReadQuery {
    node_id: String,
}
async fn read(
    State(state): State<Arc<HttpApiState>>,
    actor: SelectedActor,
    Path(agent_id): Path<String>,
    Query(query): Query<ReadQuery>,
) -> Result<JsonResponse<AgentInfo>, ApiError> {
    let request = AgentReadRequest {
        agent_ref: AgentRef {
            node_id: query.node_id,
            agent_id,
        },
    };
    gateway_http_handler!(@respond state, actor, read_agent, request)
}
macro_rules! agent_path_json {
    ($name:ident => $gw:ident) => {
        async fn $name(
            State(state): State<Arc<HttpApiState>>,
            actor: SelectedActor,
            Path(agent_id): Path<String>,
            Json(request): Json<http_request_type!($gw)>,
        ) -> Result<JsonResponse<http_response_type!($gw)>, ApiError> {
            if request.agent_ref.agent_id != agent_id {
                return Err(ApiError::from_talos_error(talos_error::TalosError::new(
                    talos_error::ErrorCode::InvalidRequest,
                    "Agent path does not match the request identity.",
                )));
            }
            gateway_http_handler!(@respond state, actor, $gw, request)
        }
    };
}
agent_path_json!(update => update_agent);
agent_path_json!(delete => delete_agent);
agent_path_json!(handoff => handoff_agent_leader);
agent_path_json!(merge => merge_agent);
agent_path_json!(move_team => move_agent_team);
agent_path_json!(send => send_agent_message);
