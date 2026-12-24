use super::{
    actor_from_identity, ApiError, ConnectionsServer, COMPUTER_HEADER, MAX_DESKTOP_FRAME_BYTES,
    MAX_DESKTOP_TICKET_BYTES, MAX_OAUTH_QUERY_BYTES, MAX_OAUTH_STATE_BYTES,
    MAX_PRODUCT_OP_BODY_BYTES, PRODUCT_OPERATION_HEADER, RETIRED_SOURCE_PEER_HEADER,
};
use crate::tickets::PreviewSubdomainRoute;
use axum::body::Body;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{RawQuery, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, Request, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use std::path::Path as FsPath;
use std::time::Duration;
use talos_app_protocol::relay::{RelayCallbackOrigin, RelayMediaKind};
use talos_auth::Actor;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{
    ApiResponse, DesktopViewGrant, FilePreviewDescriptor, McpAuthenticationStartResponse,
};
use tower::ServiceExt;
use tower_http::services::{ServeDir, ServeFile};

pub(super) async fn mcp_oauth_callback_handler(
    State(server): State<ConnectionsServer>,
    RawQuery(raw_query): RawQuery,
) -> Response {
    let result: TalosResult<Response> = async {
        let query = raw_query
            .filter(|q| q.len() <= MAX_OAUTH_QUERY_BYTES)
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::InvalidRequest,
                    "OAuth callback query is invalid.",
                )
            })?;
        let state = extract_single_oauth_state(&query)?;
        let route = server.oauth_callbacks.consume(&state)?;
        let req = Request::builder()
            .method(Method::GET)
            .uri(format!("/v1/mcp/oauth/callback?{query}"))
            .body(Body::empty())
            .map_err(|e| {
                TalosError::internal_with_source("Build OAuth callback relay request.", e)
            })?;
        server
            .relay
            .forward(
                &Actor::regular(route.owner_user_id),
                &route.computer_id,
                req,
            )
            .await
    }
    .await;
    let mut response = result.unwrap_or_else(|e| ApiError(e).into_response());
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
        .headers_mut()
        .insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    response
}

fn extract_single_oauth_state(query: &str) -> TalosResult<String> {
    let invalid = || {
        TalosError::new(
            ErrorCode::InvalidRequest,
            "OAuth callback state parameter is invalid.",
        )
    };
    let mut state = None;
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        if key == "state"
            && (value.is_empty()
                || value.len() > MAX_OAUTH_STATE_BYTES
                || state.replace(value.into_owned()).is_some())
        {
            return Err(invalid());
        }
    }
    state.ok_or_else(invalid)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DesktopStreamQuery {
    stream_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DesktopTicketMessage {
    ticket: String,
    #[serde(rename = "accessToken")]
    access_token: Option<String>,
}

pub(super) async fn desktop_stream_handler(
    State(server): State<ConnectionsServer>,
    axum::extract::Query(query): axum::extract::Query<DesktopStreamQuery>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<Response, StatusCode> {
    if headers.contains_key(header::ORIGIN)
        && !same_origin(&headers)
        && allowed_origin_header(&server, &headers).is_none()
    {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok(ws
        .max_message_size(MAX_DESKTOP_FRAME_BYTES)
        .max_frame_size(MAX_DESKTOP_FRAME_BYTES)
        .write_buffer_size(32 * 1024)
        .max_write_buffer_size(128 * 1024)
        .on_upgrade(move |socket| serve_desktop_socket(server, query.stream_id, socket)))
}

async fn serve_desktop_socket(
    server: ConnectionsServer,
    expected_stream_id: Option<String>,
    mut socket: WebSocket,
) {
    let result: TalosResult<()> = async {
        let msg = tokio::time::timeout(Duration::from_secs(5), socket.recv())
            .await
            .map_err(|_| desktop_denied())?
            .ok_or_else(desktop_denied)?
            .map_err(|_| desktop_denied())?;
        let Message::Text(text) = msg else {
            return Err(desktop_denied());
        };
        if text.len() > MAX_DESKTOP_TICKET_BYTES {
            return Err(desktop_denied());
        }
        let ticket_msg: DesktopTicketMessage =
            serde_json::from_str(&text).map_err(|_| desktop_denied())?;
        let token = ticket_msg
            .access_token
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .ok_or_else(desktop_denied)?;
        let actor = actor_from_identity(&server.auth.verify_access_token(token).await?);
        let route = server.desktop_tickets.consume(
            &actor,
            &ticket_msg.ticket,
            expected_stream_id.as_deref(),
        )?;
        let mut media = server
            .relay
            .open_media(
                &actor,
                &route.computer_id,
                route.stream_id,
                ticket_msg.ticket,
                RelayMediaKind::Desktop,
            )
            .await?;
        loop {
            tokio::select! {
                _ = media.cancel.cancelled() => break,
                incoming = socket.recv() => {
                    let Some(incoming) = incoming else { break; };
                    match incoming.map_err(|_| desktop_denied())? {
                        Message::Binary(bytes) if !bytes.is_empty() && bytes.len() <= MAX_DESKTOP_FRAME_BYTES => {
                            tokio::time::timeout(Duration::from_secs(2), media.tx.send(bytes))
                                .await
                                .map_err(|_| desktop_denied())?
                                .map_err(|_| desktop_denied())?;
                        }
                        Message::Close(_) => break,
                        Message::Ping(_) | Message::Pong(_) => {}
                        _ => return Err(desktop_denied()),
                    }
                }
                outgoing = media.rx.recv() => {
                    let Some(outgoing) = outgoing else { break; };
                    tokio::time::timeout(
                        Duration::from_secs(2),
                        socket.send(Message::Binary(outgoing?.to_vec())),
                    )
                    .await
                    .map_err(|_| desktop_denied())?
                    .map_err(|_| desktop_denied())?;
                }
            }
        }
        Ok(())
    }
    .await;
    if let Err(error) = result {
        talos_logging::report_error(&error);
    }
    let _ = tokio::time::timeout(Duration::from_millis(250), socket.close()).await;
}

fn desktop_denied() -> TalosError {
    TalosError::new(
        ErrorCode::PermissionDenied,
        "Desktop stream admission or framing was rejected.",
    )
}

fn same_origin(headers: &HeaderMap) -> bool {
    let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let Some(origin) = headers
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| url::Url::parse(v).ok())
    else {
        return false;
    };
    matches!(origin.scheme(), "http" | "https")
        && origin.username().is_empty()
        && origin.password().is_none()
        && origin.path() == "/"
        && origin.query().is_none()
        && origin.fragment().is_none()
        && origin[url::Position::BeforeHost..url::Position::AfterPort].eq_ignore_ascii_case(host)
}

pub(super) fn normalize_origin(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed = url::Url::parse(trimmed).ok()?;
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.path() != "/"
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return None;
    }
    Some(parsed.origin().ascii_serialization())
}

fn allowed_origin_header(server: &ConnectionsServer, headers: &HeaderMap) -> Option<HeaderValue> {
    let raw = headers.get(header::ORIGIN)?.to_str().ok()?.trim();
    if raw.ends_with('/') {
        return None;
    }
    let normalized = normalize_origin(raw)?;
    if !server.allowed_origins.contains(&normalized) {
        return None;
    }
    HeaderValue::from_str(raw).ok()
}

enum OriginDecision {
    NoOrigin,
    SameOrigin,
    Allowed(HeaderValue),
    Denied,
}

fn classify_origin(server: &ConnectionsServer, headers: &HeaderMap) -> OriginDecision {
    if !headers.contains_key(header::ORIGIN) {
        return OriginDecision::NoOrigin;
    }
    if same_origin(headers) {
        return OriginDecision::SameOrigin;
    }
    match allowed_origin_header(server, headers) {
        Some(value) => OriginDecision::Allowed(value),
        None => OriginDecision::Denied,
    }
}

fn strip_cors_headers(headers: &mut HeaderMap) {
    for name in [
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
        header::ACCESS_CONTROL_ALLOW_METHODS,
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        header::ACCESS_CONTROL_EXPOSE_HEADERS,
        header::ACCESS_CONTROL_MAX_AGE,
    ] {
        headers.remove(name);
    }
}

fn append_vary(headers: &mut HeaderMap, value: &'static str) {
    let already_present = headers
        .get_all(header::VARY)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|token| token.trim().eq_ignore_ascii_case(value));
    if !already_present {
        headers.append(header::VARY, HeaderValue::from_static(value));
    }
}

fn preflight_allowed_response(origin: HeaderValue, req_headers: &HeaderMap) -> Response {
    let allow_headers = req_headers
        .get(header::ACCESS_CONTROL_REQUEST_HEADERS)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .and_then(|v| HeaderValue::from_str(v).ok())
        .unwrap_or_else(|| {
            HeaderValue::from_static("authorization, content-type, x-talos-computer")
        });

    let mut response = StatusCode::OK.into_response();
    let headers = response.headers_mut();
    headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, POST, PUT, PATCH, DELETE, OPTIONS"),
    );
    headers.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, allow_headers);
    headers.insert(
        header::ACCESS_CONTROL_MAX_AGE,
        HeaderValue::from_static("600"),
    );
    append_vary(headers, "Origin");
    append_vary(headers, "Access-Control-Request-Method");
    append_vary(headers, "Access-Control-Request-Headers");
    response
}

fn preflight_denied_response() -> Response {
    let mut response = StatusCode::FORBIDDEN.into_response();
    append_vary(response.headers_mut(), "Origin");
    response
}

fn finalize_origin_response(decision: OriginDecision, mut response: Response) -> Response {
    strip_cors_headers(response.headers_mut());
    match decision {
        OriginDecision::NoOrigin => response,
        OriginDecision::SameOrigin | OriginDecision::Denied => {
            append_vary(response.headers_mut(), "Origin");
            response
        }
        OriginDecision::Allowed(origin) => {
            append_vary(response.headers_mut(), "Origin");
            response
                .headers_mut()
                .insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
            response
        }
    }
}

pub(super) async fn edge_origin_policy(
    State(server): State<ConnectionsServer>,
    request: Request<Body>,
    next: Next,
) -> Response {
    if request.uri().path() == "/talos/product/connect" {
        if request.headers().contains_key(header::ORIGIN) {
            return preflight_denied_response();
        }
        return next.run(request).await;
    }

    let decision = classify_origin(&server, request.headers());
    let is_preflight =
        request.method() == Method::OPTIONS && !request.headers().contains_key(header::UPGRADE);
    if is_preflight {
        match decision {
            OriginDecision::Denied => return preflight_denied_response(),
            OriginDecision::Allowed(origin)
                if request
                    .headers()
                    .contains_key(header::ACCESS_CONTROL_REQUEST_METHOD) =>
            {
                return preflight_allowed_response(origin, request.headers());
            }
            _ => {}
        }
    }

    let response = next.run(request).await;
    finalize_origin_response(decision, response)
}

pub(super) async fn preview_origin_isolation(
    State(server): State<ConnectionsServer>,
    mut request: Request<Body>,
    next: Next,
) -> Response {
    match match_preview_host(server.config.preview_base_url.as_deref(), request.headers()) {
        PreviewHostMatch::NotPreviewHost => next.run(request).await,
        PreviewHostMatch::InvalidPreviewHost => ApiError(TalosError::new(
            ErrorCode::InvalidRequest,
            "Personal preview host is invalid.",
        ))
        .into_response(),
        PreviewHostMatch::Subdomain(label) => {
            let route = match PreviewSubdomainRoute::from_host_label(&label) {
                Ok(Some(route)) => route,
                Ok(None) => {
                    return ApiError(TalosError::new(
                        ErrorCode::InvalidRequest,
                        "Personal preview routing identity is invalid.",
                    ))
                    .into_response();
                }
                Err(error) => return ApiError(error).into_response(),
            };
            let decision = classify_origin(&server, request.headers());
            if request.method() == Method::OPTIONS {
                match decision {
                    OriginDecision::Denied => return preflight_denied_response(),
                    OriginDecision::Allowed(origin)
                        if request
                            .headers()
                            .contains_key(header::ACCESS_CONTROL_REQUEST_METHOD) =>
                    {
                        return preflight_allowed_response(origin, request.headers());
                    }
                    _ => {}
                }
            }
            match rewrite_preview_uri(request.uri(), &route.preview_id()) {
                Ok(uri) => *request.uri_mut() = uri,
                Err(error) => return ApiError(error).into_response(),
            }
            let response = match server
                .relay
                .forward_preview(&route.computer_id(), request)
                .await
            {
                Ok(response) => response,
                Err(error) => ApiError(error).into_response(),
            };
            finalize_origin_response(decision, response)
        }
    }
}

pub(super) async fn relay_fallback(
    State(server): State<ConnectionsServer>,
    mut request: Request<Body>,
) -> Result<Response, ApiError> {
    if request.headers().contains_key(RETIRED_SOURCE_PEER_HEADER) {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Retired peer routing header is not supported.",
        )
        .into());
    }
    if let Some(webui_dir) = server.webui_dir.as_deref() {
        if should_serve_webui(&request) {
            return serve_webui_static(webui_dir, request).await;
        }
    }
    let computer_id = extract_computer_header(request.headers_mut())?;
    let actor = server.authenticate_actor(request.headers()).await?;
    request.headers_mut().remove(header::AUTHORIZATION);
    request.headers_mut().remove(header::COOKIE);
    if let Some(origin) = &server.config.callback_origin {
        request
            .extensions_mut()
            .insert(RelayCallbackOrigin(origin.clone()));
    }
    let mut response = server.relay.forward(&actor, &computer_id, request).await?;
    strip_cors_headers(response.headers_mut());
    let operation = response.headers_mut().remove(PRODUCT_OPERATION_HEADER);
    if response.status().is_success() {
        if let Some(op) = operation.as_ref().and_then(|v| v.to_str().ok()) {
            response =
                handle_product_operation(&server, &actor, &computer_id, op, response).await?;
        }
    }
    Ok(response)
}

enum PreviewHostMatch {
    NotPreviewHost,
    InvalidPreviewHost,
    Subdomain(String),
}

fn match_preview_host(preview_base_url: Option<&str>, headers: &HeaderMap) -> PreviewHostMatch {
    let Some(base) = preview_base_url.and_then(|url| url::Url::parse(url).ok()) else {
        return PreviewHostMatch::NotPreviewHost;
    };
    let Some(base_host) = base.host_str() else {
        return PreviewHostMatch::NotPreviewHost;
    };
    let Some(host_header) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
        return PreviewHostMatch::NotPreviewHost;
    };
    let Ok(incoming) = url::Url::parse(&format!("{}://{host_header}", base.scheme())) else {
        return PreviewHostMatch::NotPreviewHost;
    };
    let Some(incoming_host) = incoming.host_str() else {
        return PreviewHostMatch::NotPreviewHost;
    };
    let Some(label) = incoming_host.strip_suffix(&format!(".{base_host}")) else {
        return PreviewHostMatch::NotPreviewHost;
    };
    if !incoming.username().is_empty()
        || incoming.password().is_some()
        || incoming.port_or_known_default() != base.port_or_known_default()
    {
        return PreviewHostMatch::InvalidPreviewHost;
    }
    PreviewHostMatch::Subdomain(label.to_owned())
}

fn rewrite_preview_uri(original: &Uri, preview_id: &str) -> TalosResult<Uri> {
    let mut target = format!(
        "/v1/file-previews/resources/{preview_id}/{}",
        original.path().trim_start_matches('/')
    );
    if let Some(query) = original.query() {
        target.push('?');
        target.push_str(query);
    }
    target.parse::<Uri>().map_err(|e| {
        TalosError::from_source(ErrorCode::InvalidRequest, "Preview URI is invalid.", e)
    })
}

fn extract_computer_header(headers: &mut HeaderMap) -> TalosResult<String> {
    let header = headers.remove(COMPUTER_HEADER).ok_or_else(|| {
        TalosError::new(
            ErrorCode::InvalidRequest,
            "Missing x-talos-computer routing header.",
        )
    })?;
    let value = header
        .to_str()
        .map_err(|_| {
            TalosError::new(
                ErrorCode::InvalidRequest,
                "Product routing identity is invalid.",
            )
        })?
        .trim();
    if value.is_empty() || value.len() > 128 {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Product routing identity is invalid.",
        ));
    }
    Ok(value.to_owned())
}

async fn handle_product_operation(
    server: &ConnectionsServer,
    actor: &Actor,
    computer_id: &str,
    operation: &str,
    response: Response,
) -> TalosResult<Response> {
    if !matches!(
        operation,
        "file-preview-prepare" | "mcp-authentication-start" | "desktop-open"
    ) {
        return Ok(response);
    }
    let (mut parts, body) = response.into_parts();
    let bytes = axum::body::to_bytes(body, MAX_PRODUCT_OP_BODY_BYTES)
        .await
        .map_err(|e| {
            TalosError::internal_with_source("Read bounded product operation response.", e)
        })?;
    let out_bytes: axum::body::Bytes = match operation {
        "file-preview-prepare" => {
            let mut env: ApiResponse<FilePreviewDescriptor> = serde_json::from_slice(&bytes)
                .map_err(|e| TalosError::internal_with_source("Decode preview descriptor.", e))?;
            if let ApiResponse::Success { data } = &mut env {
                data.resource_base_url = rewrite_preview_base_url(
                    server.config.preview_base_url.as_deref(),
                    computer_id,
                    &data.preview_id,
                )?;
            }
            parts.headers.remove(header::CONTENT_LENGTH);
            parts.headers.remove(header::ETAG);
            serde_json::to_vec(&env)
                .map_err(|e| TalosError::internal_with_source("Encode preview descriptor.", e))?
                .into()
        }
        "mcp-authentication-start" => {
            let env: ApiResponse<McpAuthenticationStartResponse> = serde_json::from_slice(&bytes)
                .map_err(|e| {
                TalosError::internal_with_source("Decode MCP authorization response.", e)
            })?;
            if let ApiResponse::Success { data } = env {
                server.oauth_callbacks.remember_from_url(
                    computer_id,
                    &actor.user_id,
                    &data.authorization_url,
                )?;
            }
            bytes
        }
        "desktop-open" => {
            let env: ApiResponse<DesktopViewGrant> = serde_json::from_slice(&bytes)
                .map_err(|e| TalosError::internal_with_source("Decode desktop view grant.", e))?;
            if let ApiResponse::Success { data } = env {
                server
                    .desktop_tickets
                    .remember(computer_id, &actor.user_id, &data)?;
            }
            bytes
        }
        _ => bytes,
    };
    Ok(Response::from_parts(parts, Body::from(out_bytes)))
}

fn should_serve_webui(request: &Request<Body>) -> bool {
    if request.method() != Method::GET || request.headers().contains_key(COMPUTER_HEADER) {
        return false;
    }
    let path = request.uri().path();
    !path.starts_with("/v1/")
        && path != "/v1"
        && !path.starts_with("/health")
        && !path.starts_with("/talos/")
}

async fn serve_webui_static(
    webui_dir: &FsPath,
    request: Request<Body>,
) -> Result<Response, ApiError> {
    if has_path_traversal(request.uri().path()) {
        return Err(
            TalosError::new(ErrorCode::InvalidPath, "Static asset path is invalid.").into(),
        );
    }
    let service = ServeDir::new(webui_dir).fallback(ServeFile::new(webui_dir.join("index.html")));
    let response = match service.oneshot(request).await {
        Ok(res) => res,
        Err(err) => match err {},
    };
    Ok(response.into_response())
}

fn has_path_traversal(raw_path: &str) -> bool {
    raw_path.split('/').any(|segment| {
        let Some(decoded) = decode_percent_utf8(segment) else {
            return true;
        };
        decoded.contains('\0')
            || decoded.contains('\\')
            || decoded.split('/').any(|part| part == "..")
    })
}

fn decode_percent_utf8(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hi = (*bytes.get(i + 1)? as char).to_digit(16)? as u8;
            let lo = (*bytes.get(i + 2)? as char).to_digit(16)? as u8;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn rewrite_preview_base_url(
    preview_base_url: Option<&str>,
    computer_id: &str,
    preview_id: &str,
) -> TalosResult<Option<String>> {
    let Some(base) = preview_base_url else {
        return Ok(None);
    };
    let mut origin = url::Url::parse(base)
        .map_err(|e| TalosError::internal_with_source("Resolve preview base URL.", e))?;
    let host = origin
        .host_str()
        .ok_or_else(|| TalosError::internal("Preview base URL has no host."))?
        .to_owned();
    let route = PreviewSubdomainRoute::new(computer_id, preview_id)?;
    origin
        .set_host(Some(&format!("{}.{host}", route.host_label())))
        .map_err(|e| TalosError::internal_with_source("Resolve isolated preview host.", e))?;
    origin.set_path("/");
    origin.set_query(None);
    origin.set_fragment(None);
    Ok(Some(origin.to_string()))
}
