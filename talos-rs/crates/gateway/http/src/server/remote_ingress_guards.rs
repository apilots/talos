//! Request envelope, header, path, method, and response-header guards for
//! restricted Direct and Tunnel Gateway ingress.

use axum::extract::Request;
use axum::http::header::{
    ACCESS_CONTROL_ALLOW_ORIGIN, CACHE_CONTROL, CONTENT_LENGTH, CONTENT_TYPE, HOST, ORIGIN,
    TRANSFER_ENCODING, VARY, X_CONTENT_TYPE_OPTIONS,
};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use talos_auth::RequestIdentity;
use talos_error::{ErrorCode, TalosError};
use talos_types::RouteOperation;

use super::auth::{LocalAttachment, LocalSystemAuth, LocalSystemPrincipal, RelayDelegatedAuth};
use super::computer_routing::SelectedComputer;
use super::errors::ApiError;
use super::remote_auth::{
    RemoteRequestProof, RemoteRequestScope, ValidatedIngressConfig, HEADER_ROUTE_DEVICE_PROOF,
    HEADER_ROUTE_SESSION_TOKEN,
};

const AMBIENT_CREDENTIAL_HEADERS: &[&str] = &["cookie", "authorization", "proxy-authorization"];

const FORBIDDEN_IDENTITY_AND_SPOOF_HEADERS: &[&str] = &[
    "forwarded",
    "x-forwarded-for",
    "x-forwarded-host",
    "x-forwarded-proto",
    "x-forwarded-port",
    "x-forwarded-user",
    "x-forwarded-email",
    "x-forwarded-groups",
    "x-real-ip",
    "x-auth-user",
    "x-user-id",
    "remote-user",
    "x-original-host",
    "x-original-url",
    "x-rewrite-url",
    "x-http-method-override",
    "x-method-override",
];

pub(super) type GuardResult<T> = Result<T, Box<Response>>;

pub(super) enum RestrictedRoute {
    Challenge,
    CreateSession,
    Product(RemoteRequestScope),
}

pub(super) fn strip_in_process_auth_extensions(req: &mut Request) {
    let extensions = req.extensions_mut();
    extensions.remove::<RequestIdentity>();
    extensions.remove::<super::desktop::TicketIssuer>();
    extensions.remove::<talos_app_protocol::relay::AccessScope>();
    extensions.remove::<talos_gateway::McpCallbackBinding>();
    extensions.remove::<talos_gateway::McpCallbackListener>();
    extensions.remove::<talos_app_protocol::relay::RelayPreviewOrigin>();
    extensions.remove::<talos_app_protocol::relay::RelayCallbackOrigin>();
    extensions.remove::<LocalAttachment>();
    extensions.remove::<LocalSystemAuth>();
    extensions.remove::<LocalSystemPrincipal>();
    extensions.remove::<RelayDelegatedAuth>();
    extensions.remove::<SelectedComputer>();
    extensions.remove::<talos_app_protocol::relay::RelayRequestIdentity>();
}

pub(super) fn validate_request_envelope(
    req: &Request,
    config: &ValidatedIngressConfig,
) -> GuardResult<Option<String>> {
    if req.uri().to_string().len() > config.max_uri_bytes {
        return Err(error_response(
            ErrorCode::InvalidRequest,
            "Request URI exceeds restricted ingress limit.",
        ));
    }
    let headers = req.headers();
    if headers.len() > config.max_header_count {
        return Err(error_response(
            ErrorCode::InvalidRequest,
            "Request header count exceeds restricted ingress limit.",
        ));
    }
    if headers
        .values()
        .any(|value| value.as_bytes().len() > config.max_header_value_bytes)
    {
        return Err(error_response(
            ErrorCode::InvalidRequest,
            "Request header value exceeds restricted ingress limit.",
        ));
    }
    if headers.keys().any(|name| {
        name.as_str().starts_with("x-talos-")
            && !matches!(
                name.as_str(),
                HEADER_ROUTE_SESSION_TOKEN
                    | HEADER_ROUTE_DEVICE_PROOF
                    | super::remote_product::OPERATION
            )
    }) {
        return Err(error_response(
            ErrorCode::PermissionDenied,
            "Unexpected Talos header on restricted ingress.",
        ));
    }
    if AMBIENT_CREDENTIAL_HEADERS
        .iter()
        .any(|name| headers.contains_key(*name))
    {
        return Err(error_response(
            ErrorCode::PermissionDenied,
            "Ambient credentials are not permitted on restricted remote ingress.",
        ));
    }
    if FORBIDDEN_IDENTITY_AND_SPOOF_HEADERS
        .iter()
        .any(|name| headers.contains_key(*name))
    {
        return Err(error_response(
            ErrorCode::PermissionDenied,
            "Forwarded identity and spoofed routing headers are not permitted.",
        ));
    }
    validate_host_header(req, config)?;
    validate_origin_header(headers, config)
}

fn validate_host_header(req: &Request, config: &ValidatedIngressConfig) -> GuardResult<()> {
    if let Some(authority) = req.uri().authority() {
        if !config.expected_host.matches(authority.as_str()) {
            return Err(error_response(
                ErrorCode::PermissionDenied,
                "Request URI authority does not match restricted ingress host.",
            ));
        }
    }
    let mut values = req.headers().get_all(HOST).iter();
    let Some(first) = values.next() else {
        return Err(error_response(
            ErrorCode::PermissionDenied,
            "Restricted remote ingress requires an exact Host header.",
        ));
    };
    if values.next().is_some() {
        return Err(error_response(
            ErrorCode::PermissionDenied,
            "Duplicate Host headers are not permitted.",
        ));
    }
    let host_str = first.to_str().map_err(|_| {
        error_response(
            ErrorCode::PermissionDenied,
            "Host header must be valid ASCII.",
        )
    })?;
    if !config.expected_host.matches(host_str) {
        return Err(error_response(
            ErrorCode::PermissionDenied,
            "Host header does not match restricted ingress authority.",
        ));
    }
    Ok(())
}

fn validate_origin_header(
    headers: &HeaderMap,
    config: &ValidatedIngressConfig,
) -> GuardResult<Option<String>> {
    let mut values = headers.get_all(ORIGIN).iter();
    let Some(first) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(error_response(
            ErrorCode::PermissionDenied,
            "Duplicate Origin headers are not permitted.",
        ));
    }
    let origin_str = first.to_str().map_err(|_| {
        error_response(
            ErrorCode::PermissionDenied,
            "Origin header must be valid ASCII.",
        )
    })?;
    if origin_str.is_empty()
        || origin_str.eq_ignore_ascii_case("null")
        || !config.allowed_origins.contains(origin_str)
    {
        return Err(error_response(
            ErrorCode::PermissionDenied,
            "Origin is not allowed on restricted remote ingress.",
        ));
    }
    Ok(Some(origin_str.to_string()))
}

pub(super) fn match_restricted_route(
    method: &Method,
    raw_path: &str,
) -> GuardResult<RestrictedRoute> {
    if !raw_path.starts_with('/')
        || raw_path.contains("//")
        || raw_path.contains('\\')
        || raw_path.contains('%')
        || raw_path
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err(error_response(
            ErrorCode::InvalidRequest,
            "Ambiguous or malformed path encoding is not permitted on restricted ingress.",
        ));
    }
    let segments: Vec<&str> = raw_path.split('/').collect();
    if segments
        .iter()
        .any(|segment| matches!(*segment, "." | ".."))
    {
        return Err(error_response(
            ErrorCode::InvalidRequest,
            "Dot path segments are not permitted on restricted ingress.",
        ));
    }

    match segments.as_slice() {
        ["", "v1", "route-sessions", "challenge"] => {
            require_method(method, &Method::POST, RestrictedRoute::Challenge)
        }
        ["", "v1", "route-sessions"] => {
            require_method(method, &Method::POST, RestrictedRoute::CreateSession)
        }
        ["", "v1", "sessions", session_id, rest @ ..] => {
            let operation = match rest {
                [] => RouteOperation::SessionDetailRead,
                ["active-turn"] => RouteOperation::SessionActiveTurnRead,
                ["message-queue"] => RouteOperation::SessionQueueRead,
                ["history"] => RouteOperation::SessionHistoryRead,
                ["events"] => RouteOperation::SessionEventsSubscribe,
                ["timeline", "recovery"] => RouteOperation::SessionTimelineRecoveryRead,
                _ => {
                    return Err(Box::new(
                        ApiError::new(ErrorCode::ResourceNotFound).into_response(),
                    ))
                }
            };
            validate_session_id_segment(session_id)?;
            require_method(
                method,
                &Method::GET,
                RestrictedRoute::Product(RemoteRequestScope {
                    operation,
                    session_id: (*session_id).to_string(),
                }),
            )
        }
        _ => Err(Box::new(
            ApiError::new(ErrorCode::ResourceNotFound).into_response(),
        )),
    }
}

fn require_method(
    actual: &Method,
    expected: &Method,
    route: RestrictedRoute,
) -> GuardResult<RestrictedRoute> {
    if actual == expected {
        Ok(route)
    } else {
        Err(Box::new(restricted_method_not_allowed_response()))
    }
}

fn validate_session_id_segment(session_id: &str) -> GuardResult<()> {
    if session_id.is_empty()
        || session_id.len() > 128
        || !session_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(error_response(
            ErrorCode::InvalidRequest,
            "Session identifier in path is invalid.",
        ));
    }
    Ok(())
}

pub(super) fn validate_setup_request(
    headers: &HeaderMap,
    max_body_bytes: usize,
) -> GuardResult<()> {
    if headers.contains_key(HEADER_ROUTE_SESSION_TOKEN)
        || headers.contains_key(HEADER_ROUTE_DEVICE_PROOF)
    {
        return Err(error_response(
            ErrorCode::PermissionDenied,
            "Route session proof headers are not permitted on session setup endpoints.",
        ));
    }
    if let Some(len) = parse_content_length(headers)? {
        if len > max_body_bytes {
            return Err(error_response(
                ErrorCode::UploadTooLarge,
                "Request body exceeds restricted ingress limit.",
            ));
        }
    }
    Ok(())
}

pub(super) fn validate_empty_body(headers: &HeaderMap) -> GuardResult<()> {
    if headers.contains_key(TRANSFER_ENCODING) {
        return Err(error_response(
            ErrorCode::InvalidRequest,
            "This request on restricted ingress must not carry a request body.",
        ));
    }
    if let Some(len) = parse_content_length(headers)? {
        if len > 0 {
            return Err(error_response(
                ErrorCode::UploadTooLarge,
                "This request on restricted ingress must not carry a request body.",
            ));
        }
    }
    Ok(())
}

pub(super) fn parse_content_length(headers: &HeaderMap) -> GuardResult<Option<usize>> {
    let mut values = headers.get_all(CONTENT_LENGTH).iter();
    let Some(first) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(error_response(
            ErrorCode::InvalidRequest,
            "Duplicate Content-Length headers are not permitted.",
        ));
    }
    let parsed = first
        .to_str()
        .ok()
        .map(str::trim)
        .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|value| value.parse::<usize>().ok())
        .ok_or_else(|| {
            error_response(ErrorCode::InvalidRequest, "Invalid Content-Length header.")
        })?;
    Ok(Some(parsed))
}

pub(super) fn extract_remote_proof(headers: &HeaderMap) -> GuardResult<RemoteRequestProof> {
    Ok(RemoteRequestProof {
        session_token: single_required_header(headers, HEADER_ROUTE_SESSION_TOKEN)?,
        device_proof: single_required_header(headers, HEADER_ROUTE_DEVICE_PROOF)?,
    })
}

fn single_required_header(headers: &HeaderMap, name: &'static str) -> GuardResult<String> {
    let mut values = headers.get_all(name).iter();
    let Some(first) = values.next() else {
        return Err(Box::new(
            ApiError::new(ErrorCode::Unauthenticated).into_response(),
        ));
    };
    if values.next().is_some() {
        return Err(error_response(
            ErrorCode::InvalidRequest,
            "Duplicate route authentication headers are not permitted.",
        ));
    }
    let value = first
        .to_str()
        .map(str::trim)
        .ok()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Box::new(ApiError::new(ErrorCode::Unauthenticated).into_response()))?;
    Ok(value.to_string())
}

pub(super) fn apply_response_headers(
    mut response: Response,
    allowed_origin: Option<&str>,
) -> Response {
    let is_sse = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("text/event-stream"));
    let headers = response.headers_mut();
    headers.insert(
        CACHE_CONTROL,
        HeaderValue::from_static(if is_sse {
            "no-cache, no-store"
        } else {
            "no-store"
        }),
    );
    headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.remove(ACCESS_CONTROL_ALLOW_ORIGIN);
    if let Some(origin) = allowed_origin {
        if let Ok(value) = HeaderValue::from_str(origin) {
            headers.insert(ACCESS_CONTROL_ALLOW_ORIGIN, value);
            headers.insert(VARY, HeaderValue::from_static("Origin"));
        }
    }
    response
}

pub(super) async fn restricted_not_found_handler() -> Response {
    ApiError::new(ErrorCode::ResourceNotFound).into_response()
}

pub(super) async fn restricted_method_not_allowed_handler() -> Response {
    restricted_method_not_allowed_response()
}

pub(super) fn restricted_method_not_allowed_response() -> Response {
    let error = TalosError::new(
        ErrorCode::InvalidRequest,
        "The HTTP method is not supported for this endpoint.",
    );
    (
        StatusCode::METHOD_NOT_ALLOWED,
        Json(talos_types::ApiResponse::<()>::error(error.to_api_error())),
    )
        .into_response()
}

pub(super) fn error_response(code: ErrorCode, message: &'static str) -> Box<Response> {
    Box::new(ApiError::from_talos_error(TalosError::new(code, message)).into_response())
}
