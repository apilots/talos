//! Shared HTTP response and error-status mapping helpers for Connections Control.

use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use serde::Serialize;
use talos_error::{ErrorCode, TalosError};
use talos_types::ApiResponse;

/// Only the Control grant handler may expose retry metadata across origins.
#[derive(Clone, Copy)]
pub(crate) struct DrainingGrant;

pub(crate) struct ApiError(pub(crate) TalosError);

impl From<TalosError> for ApiError {
    fn from(error: TalosError) -> Self {
        Self(error)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        talos_logging::report_error(&self.0);
        let status = status_for_error_code(self.0.error_code());
        (
            status,
            Json(ApiResponse::<()>::error(self.0.to_api_error())),
        )
            .into_response()
    }
}

pub(crate) fn api_success<T: Serialize>(data: T) -> Json<ApiResponse<T>> {
    Json(ApiResponse::success(data))
}

pub(crate) fn no_store_success<T: Serialize>(data: T) -> Response {
    (
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        api_success(data),
    )
        .into_response()
}

pub(crate) fn status_for_error_code(code: ErrorCode) -> StatusCode {
    match code {
        ErrorCode::InvalidRequest
        | ErrorCode::InvalidRetryRequest
        | ErrorCode::InvalidCursor
        | ErrorCode::InvalidPath
        | ErrorCode::SymlinkNotSupported
        | ErrorCode::NotDirectory
        | ErrorCode::InvalidName
        | ErrorCode::UnsupportedAttachment
        | ErrorCode::FileInputRejected
        | ErrorCode::ContextWindowExceeded => StatusCode::BAD_REQUEST,
        ErrorCode::Unauthenticated => StatusCode::UNAUTHORIZED,
        ErrorCode::PermissionDenied | ErrorCode::FsDisabled | ErrorCode::PathOutsideRoot => {
            StatusCode::FORBIDDEN
        }
        ErrorCode::ResourceNotFound | ErrorCode::SessionNotFound | ErrorCode::PathNotFound => {
            StatusCode::NOT_FOUND
        }
        ErrorCode::ResourceExpired | ErrorCode::EventCursorExpired => StatusCode::GONE,
        ErrorCode::Conflict
        | ErrorCode::ActiveTurnRunning
        | ErrorCode::MessageQueueFull
        | ErrorCode::MessageQueueBusy
        | ErrorCode::RetrySourceCompleted
        | ErrorCode::RetrySourceMismatch
        | ErrorCode::IdempotencyConflict
        | ErrorCode::AlreadyExists
        | ErrorCode::Cancelled
        | ErrorCode::SessionHeld => StatusCode::CONFLICT,
        ErrorCode::UploadTooLarge | ErrorCode::AttachmentLimitExceeded => {
            StatusCode::PAYLOAD_TOO_LARGE
        }
        ErrorCode::UnsupportedMediaType => StatusCode::UNSUPPORTED_MEDIA_TYPE,
        ErrorCode::SessionBudgetExceeded | ErrorCode::UsageLimitExceeded => {
            StatusCode::TOO_MANY_REQUESTS
        }
        ErrorCode::ProviderUnavailable | ErrorCode::ServiceUnavailable => {
            StatusCode::SERVICE_UNAVAILABLE
        }
        ErrorCode::ToolExecutionFailed => StatusCode::BAD_GATEWAY,
        ErrorCode::Timeout => StatusCode::GATEWAY_TIMEOUT,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    }
}
