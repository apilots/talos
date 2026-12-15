use super::access::shared_actor;
use super::errors::{api_success, ApiError, JsonResponse};
use super::state::HttpApiState;
use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use std::sync::Arc;
use talos_auth::RequestIdentity;

pub(super) fn routes() -> axum::Router<Arc<HttpApiState>> {
    use axum::routing::{get, patch, post, put};
    axum::Router::new()
        .route(
            "/v1/computers",
            get(list_computers_handler).post(create_computer_handler),
        )
        .route(
            "/v1/computers/enrollment",
            post(issue_worker_enrollment_handler),
        )
        .route("/v1/computers/local", get(local_computer_handler))
        .route(
            "/v1/computers/managed-worker",
            get(read_managed_worker_handler).post(create_managed_worker_handler),
        )
        .route(
            "/v1/computers/managed-worker/:instance_id/start",
            post(start_managed_worker_handler),
        )
        .route(
            "/v1/computers/managed-worker/:instance_id/stop",
            post(stop_managed_worker_handler),
        )
        .route(
            "/v1/computers/managed-worker/:instance_id/reset",
            post(reset_managed_worker_handler),
        )
        .route(
            "/v1/computers/managed-worker/:instance_id/delete",
            post(delete_managed_worker_handler),
        )
        .route(
            "/v1/computers/:node_id",
            get(read_computer_handler).delete(delete_computer_handler),
        )
        .route(
            "/v1/computers/:node_id/name",
            patch(rename_computer_handler),
        )
        .route(
            "/v1/computers/:node_id/status",
            put(set_computer_status_handler),
        )
        .route(
            "/v1/computers/:node_id/credential",
            post(rotate_computer_credential_handler),
        )
}

async fn issue_worker_enrollment_handler(
    State(state): State<Arc<HttpApiState>>,
    actor: axum::extract::Extension<RequestIdentity>,
) -> Result<Response, ApiError> {
    let response = state
        .app
        .nodes
        .issue_worker_enrollment(&shared_actor(&actor.0))
        .await
        .map_err(ApiError::from_talos_error)?;
    Ok((
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        api_success(response),
    )
        .into_response())
}

async fn local_computer_handler(
    State(state): State<Arc<HttpApiState>>,
    actor: axum::extract::Extension<RequestIdentity>,
) -> Result<JsonResponse<talos_types::LocalComputerResponse>, ApiError> {
    state
        .app
        .local_computer(&shared_actor(&actor.0))
        .await
        .map(api_success)
        .map_err(ApiError::from_talos_error)
}

gateway_http_handlers! {
    query pub(super) list_computers_handler => list_computers;
    path pub(super) read_computer_handler => read_computer [node_id];
    path_json pub(super) rename_computer_handler => rename_computer [node_id];
    path_json pub(super) set_computer_status_handler => set_computer_status [node_id];
    path pub(super) delete_computer_handler => delete_computer [node_id];
    no_arg read_managed_worker_handler => read_managed_worker;
    no_arg create_managed_worker_handler => create_managed_worker;
    path_json_fields start_managed_worker_handler => start_managed_worker [ManagedWorkerActionBody, instance_id, expected_generation];
    path_json_fields stop_managed_worker_handler => stop_managed_worker [ManagedWorkerActionBody, instance_id, expected_generation];
    path_json_fields reset_managed_worker_handler => reset_managed_worker [ManagedWorkerActionBody, instance_id, expected_generation];
    path_json_fields delete_managed_worker_handler => delete_managed_worker [DeleteManagedWorkerBody, instance_id, expected_generation, confirm_data_loss];
}

pub(super) async fn create_computer_handler(
    State(state): State<Arc<HttpApiState>>,
    actor: axum::extract::Extension<RequestIdentity>,
    Json(request): Json<talos_types::CreateNodeRequest>,
) -> Result<Response, ApiError> {
    let response = state
        .gateway
        .create_computer(&shared_actor(&actor.0), request)
        .await
        .map_err(ApiError::from_talos_error)?;
    Ok((
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        api_success(response),
    )
        .into_response())
}

pub(super) async fn rotate_computer_credential_handler(
    State(state): State<Arc<HttpApiState>>,
    actor: axum::extract::Extension<RequestIdentity>,
    Path(node_id): Path<String>,
    Json(mut request): Json<talos_types::RotateCredentialRequest>,
) -> Result<Response, ApiError> {
    request.node_id = node_id;
    let response = state
        .gateway
        .rotate_computer_credential(&shared_actor(&actor.0), request)
        .await
        .map_err(ApiError::from_talos_error)?;
    Ok((
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        api_success(response),
    )
        .into_response())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ManagedWorkerActionBody {
    expected_generation: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DeleteManagedWorkerBody {
    expected_generation: u32,
    confirm_data_loss: bool,
}
