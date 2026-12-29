use super::request_scope::ProductJson;
use std::sync::Arc;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use talos_types::StartTurnRequest;

use super::access::SelectedActor;
use super::errors::{api_success_with_status, ApiError};
use super::state::HttpApiState;

pub(super) async fn start_turn_handler(
    State(state): State<Arc<HttpApiState>>,
    SelectedActor(actor): SelectedActor,
    headers: HeaderMap,
    ProductJson(request): ProductJson<StartTurnRequest>,
) -> Result<Response, ApiError> {
    let idempotency_key = start_turn_idempotency_key(&headers, request.client_request_id.clone())?;
    let ack = state
        .gateway
        .start_turn(
            &actor,
            talos_types::talos::SessionSource::http(),
            request,
            idempotency_key,
        )
        .await
        .map_err(ApiError::from_talos_error)?;
    Ok(api_success_with_status(StatusCode::ACCEPTED, ack))
}

gateway_http_handlers! {
    json_status pub(super) retry_turn_handler => retry_turn [StatusCode::ACCEPTED];
    json pub(super) interrupt_turn_handler => interrupt_turn;
    json pub(super) submit_turn_input_handler => submit_turn_input;
    json pub(super) withdraw_turn_input_handler => withdraw_turn_input;
}

pub(super) fn start_turn_idempotency_key(
    headers: &HeaderMap,
    client_request_id: Option<String>,
) -> Result<Option<String>, ApiError> {
    let header_key = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string);
    if let (Some(header), Some(body)) = (&header_key, &client_request_id) {
        if header != body {
            return Err(ApiError::new(talos_error::ErrorCode::InvalidRequest));
        }
    }
    Ok(header_key.or(client_request_id))
}
