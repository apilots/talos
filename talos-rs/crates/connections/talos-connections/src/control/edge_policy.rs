use axum::http::Method;
use talos_app_protocol::relay::RelayRouteRegistration;
use talos_error::{ErrorCode, TalosError, TalosResult};

pub(crate) fn authorize_preview_capability_request(method: &Method, path: &str) -> TalosResult<()> {
    if !matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS)
        || !path.starts_with("/v1/file-previews/resources/")
    {
        return Err(TalosError::new(
            ErrorCode::PermissionDenied,
            "Only scoped preview resources use capability relay.",
        ));
    }
    Ok(())
}

pub(crate) fn validate_required_route_registration(
    request_path: &str,
    has_callback_origin: bool,
    registration: Option<&RelayRouteRegistration>,
) -> TalosResult<()> {
    match request_path {
        "/v1/desktop/open" => match registration {
            Some(RelayRouteRegistration::DesktopMedia { .. }) => Ok(()),
            _ => Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Relayed desktop open response requires desktop media route registration.",
            )),
        },
        "/v1/mcp/servers/auth/start" if has_callback_origin => match registration {
            Some(RelayRouteRegistration::McpOAuthCallback { .. }) => Ok(()),
            _ => Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Relayed public MCP OAuth start response requires callback route registration.",
            )),
        },
        _ => Ok(()),
    }
}

/// Convert a product request to an advisory transport priority before admission.
/// This hint has no effect on authorization or the set of permitted operations.
pub(crate) fn assign_lane(request: &mut axum::extract::Request) {
    use talos_app_protocol::relay::{RelayLane, RELAY_FILE_TRANSFER_HEADER};
    let hint = request.headers_mut().remove(RELAY_FILE_TRANSFER_HEADER);
    let path = request.uri().path();
    let lane = if path.contains("/media") || path.contains("/desktop/stream") {
        RelayLane::Media
    } else if (path == "/v1/app/request" && hint.is_some_and(|value| value == "true"))
        || path.starts_with("/v1/file-previews/resources/")
        || path.contains("/files")
        || path.contains("/file/")
        || path.contains("/artifacts")
        || path.contains("/artifact/")
    {
        RelayLane::File
    } else {
        RelayLane::Interactive
    };
    request.extensions_mut().insert(lane);
}
