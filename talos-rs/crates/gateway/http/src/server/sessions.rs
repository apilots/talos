use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::response::Json;
use serde::Deserialize;
use talos_agent_api::SessionHistoryResponse;
use talos_auth::RequestIdentity;
use talos_types::{
    SessionForkRequest, SessionGetRequest, SessionGetResponse, SessionHistoryRequest,
};

use super::errors::{ApiError, JsonResponse};
use super::state::HttpApiState;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct SessionHistoryQuery {
    sort: Option<talos_types::SessionHistorySort>,
    cursor: Option<String>,
    limit: Option<usize>,
}

gateway_http_handlers! {
    product_query pub(super) list_sessions_handler => list_sessions;
    path_json pub(super) patch_session_handler => patch_session [session_id];
    path pub(super) close_session_handler => close_session [session_id];
    path pub(super) delete_session_handler => delete_session [session_id];
    path pub(super) compact_session_handler => compact_session [session_id];
    path pub(super) clear_session_handler => clear_session [session_id];
    path pub(super) rebuild_session_view_handler => rebuild_session_view [session_id];
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SessionGetQuery {
    #[serde(default)]
    include_agent_identity: bool,
}

pub(super) async fn get_session_handler(
    State(state): State<Arc<HttpApiState>>,
    actor: axum::extract::Extension<RequestIdentity>,
    Path(session_id): Path<String>,
    Query(query): Query<SessionGetQuery>,
) -> Result<JsonResponse<SessionGetResponse>, ApiError> {
    let request = SessionGetRequest {
        session_id,
        include_agent_identity: query.include_agent_identity,
    };
    gateway_http_handler!(@respond state, actor, get_session, request)
}

pub(super) async fn session_activity_handler(
    State(state): State<Arc<HttpApiState>>,
    actor: axum::extract::Extension<RequestIdentity>,
    Path(session_id): Path<String>,
    Json(action): Json<talos_types::SessionActivityAction>,
) -> Result<JsonResponse<talos_types::SessionActivityResponse>, ApiError> {
    let request = talos_types::SessionActivityParams { session_id, action };
    gateway_http_handler!(@respond state, actor, session_activity, request)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SubagentsQuery {
    cursor: Option<String>,
    limit: Option<usize>,
}

pub(super) async fn session_subagents_handler(
    State(state): State<Arc<HttpApiState>>,
    actor: axum::extract::Extension<RequestIdentity>,
    Path(session_id): Path<String>,
    Query(query): Query<SubagentsQuery>,
) -> Result<JsonResponse<talos_types::SessionSubagentsResponse>, ApiError> {
    let request = talos_types::SessionSubagentsRequest {
        session_id,
        cursor: query.cursor,
        limit: query.limit,
    };
    gateway_http_handler!(@respond state, actor, get_session_subagents, request)
}

pub(super) async fn get_session_history_handler(
    State(state): State<Arc<HttpApiState>>,
    actor: axum::extract::Extension<RequestIdentity>,
    Path(session_id): Path<String>,
    Query(query): Query<SessionHistoryQuery>,
) -> Result<JsonResponse<SessionHistoryResponse>, ApiError> {
    let request = SessionHistoryRequest {
        sort: query.sort,
        session_id,
        cursor: query.cursor,
        limit: query.limit,
    };
    gateway_http_handler!(@respond state, actor, get_session_history, request)
}

pub(super) async fn fork_session_handler(
    State(state): State<Arc<HttpApiState>>,
    actor: axum::extract::Extension<RequestIdentity>,
    Path(session_id): Path<String>,
    Json(request): Json<SessionForkRequest>,
) -> Result<JsonResponse<talos_types::SessionInfo>, ApiError> {
    if request.session_id != session_id {
        return Err(ApiError::from_talos_error(talos_error::TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "Fork Session identity does not match the route.",
        )));
    }
    gateway_http_handler!(@respond state, actor, fork_session, request)
}

#[cfg(test)]
#[path = "sessions_tests.rs"]
mod tests;
