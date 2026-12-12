use super::product_scope::ProductQuery;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::response::Json;
use serde::Deserialize;
use talos_agent_api::SessionHistoryResponse;
use talos_auth::RequestIdentity;
use talos_types::{
    SessionClearRequest, SessionCloseRequest, SessionCloseResponse, SessionCompactRequest,
    SessionDeleteRequest, SessionForkRequest, SessionGetRequest, SessionHistoryRequest,
    SessionListRequest, SessionPatchRequest, SessionRebuildViewRequest,
};

use super::access::shared_actor;
use super::errors::{api_success, ApiError, JsonResponse};
use super::state::HttpApiState;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct SessionHistoryQuery {
    sort: Option<talos_types::SessionHistorySort>,
    cursor: Option<String>,
    limit: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SessionGetQuery {
    #[serde(default)]
    include_agent_identity: bool,
}

pub(super) async fn list_sessions_handler(
    State(state): State<Arc<HttpApiState>>,
    actor: axum::extract::Extension<RequestIdentity>,
    ProductQuery(request): ProductQuery<SessionListRequest>,
) -> Result<JsonResponse<talos_types::SessionListResponse>, ApiError> {
    let response = state
        .gateway
        .list_sessions(&shared_actor(&actor.0), request)
        .await
        .map_err(ApiError::from_talos_error)?;
    Ok(api_success(response))
}

pub(super) async fn get_session_handler(
    State(state): State<Arc<HttpApiState>>,
    actor: axum::extract::Extension<RequestIdentity>,
    Path(session_id): Path<String>,
    Query(query): Query<SessionGetQuery>,
) -> Result<JsonResponse<talos_types::SessionGetResponse>, ApiError> {
    let session = state
        .gateway
        .get_session(
            &shared_actor(&actor.0),
            SessionGetRequest {
                session_id,
                include_agent_identity: query.include_agent_identity,
            },
        )
        .await
        .map_err(ApiError::from_talos_error)?;

    Ok(api_success(session))
}

pub(super) async fn session_activity_handler(
    State(state): State<Arc<HttpApiState>>,
    actor: axum::extract::Extension<RequestIdentity>,
    Path(session_id): Path<String>,
    Json(action): Json<talos_types::SessionActivityAction>,
) -> Result<JsonResponse<talos_types::SessionActivityResponse>, ApiError> {
    let response = state
        .gateway
        .session_activity(
            &shared_actor(&actor.0),
            talos_types::SessionActivityParams { session_id, action },
        )
        .await
        .map_err(ApiError::from_talos_error)?;
    Ok(api_success(response))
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
    let response = state
        .gateway
        .session_subagents(
            &shared_actor(&actor.0),
            talos_types::SessionSubagentsRequest {
                session_id,
                cursor: query.cursor,
                limit: query.limit,
            },
        )
        .await
        .map_err(ApiError::from_talos_error)?;
    Ok(api_success(response))
}

pub(super) async fn get_session_history_handler(
    State(state): State<Arc<HttpApiState>>,
    actor: axum::extract::Extension<RequestIdentity>,
    Path(session_id): Path<String>,
    Query(query): Query<SessionHistoryQuery>,
) -> Result<JsonResponse<SessionHistoryResponse>, ApiError> {
    let response = state
        .gateway
        .get_session_history(
            &shared_actor(&actor.0),
            SessionHistoryRequest {
                sort: query.sort,
                session_id,
                cursor: query.cursor,
                limit: query.limit,
            },
        )
        .await
        .map_err(ApiError::from_talos_error)?;

    Ok(api_success(response))
}

pub(super) async fn patch_session_handler(
    State(state): State<Arc<HttpApiState>>,
    actor: axum::extract::Extension<RequestIdentity>,
    Path(session_id): Path<String>,
    Json(mut request): Json<SessionPatchRequest>,
) -> Result<JsonResponse<talos_types::SessionUpdateResponse>, ApiError> {
    request.session_id = session_id;
    let response = state
        .gateway
        .patch_session(&shared_actor(&actor.0), request)
        .await
        .map_err(ApiError::from_talos_error)?;

    Ok(api_success(response))
}

pub(super) async fn close_session_handler(
    State(state): State<Arc<HttpApiState>>,
    actor: axum::extract::Extension<RequestIdentity>,
    Path(session_id): Path<String>,
) -> Result<JsonResponse<SessionCloseResponse>, ApiError> {
    let response = state
        .gateway
        .close_session(&shared_actor(&actor.0), SessionCloseRequest { session_id })
        .await
        .map_err(ApiError::from_talos_error)?;
    Ok(api_success(response))
}

pub(super) async fn delete_session_handler(
    State(state): State<Arc<HttpApiState>>,
    actor: axum::extract::Extension<RequestIdentity>,
    Path(session_id): Path<String>,
) -> Result<JsonResponse<talos_types::SessionDeleteResponse>, ApiError> {
    let response = state
        .gateway
        .delete_session(&shared_actor(&actor.0), SessionDeleteRequest { session_id })
        .await
        .map_err(ApiError::from_talos_error)?;
    Ok(api_success(response))
}

pub(super) async fn compact_session_handler(
    State(state): State<Arc<HttpApiState>>,
    actor: axum::extract::Extension<RequestIdentity>,
    Path(session_id): Path<String>,
) -> Result<JsonResponse<talos_types::SessionCompactResponse>, ApiError> {
    let session = state
        .gateway
        .compact_session(
            &shared_actor(&actor.0),
            SessionCompactRequest { session_id },
        )
        .await
        .map_err(ApiError::from_talos_error)?;
    Ok(api_success(session))
}

pub(super) async fn clear_session_handler(
    State(state): State<Arc<HttpApiState>>,
    actor: axum::extract::Extension<RequestIdentity>,
    Path(session_id): Path<String>,
) -> Result<JsonResponse<talos_types::SessionClearResponse>, ApiError> {
    let session = state
        .gateway
        .clear_session(&shared_actor(&actor.0), SessionClearRequest { session_id })
        .await
        .map_err(ApiError::from_talos_error)?;
    Ok(api_success(session))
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
    let session = state
        .gateway
        .fork_session(&shared_actor(&actor.0), request)
        .await
        .map_err(ApiError::from_talos_error)?;
    Ok(api_success(session))
}

pub(super) async fn rebuild_session_view_handler(
    State(state): State<Arc<HttpApiState>>,
    actor: axum::extract::Extension<RequestIdentity>,
    Path(session_id): Path<String>,
) -> Result<JsonResponse<talos_types::SessionRebuildViewResponse>, ApiError> {
    let session = state
        .gateway
        .rebuild_session_view(
            &shared_actor(&actor.0),
            SessionRebuildViewRequest { session_id },
        )
        .await
        .map_err(ApiError::from_talos_error)?;
    Ok(api_success(session))
}

#[cfg(test)]
#[path = "sessions_tests.rs"]
mod tests;
