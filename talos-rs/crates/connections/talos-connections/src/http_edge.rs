use super::{
    actor_from_identity, ApiError, ConnectionsServer, COMPUTER_HEADER, MAX_DESKTOP_FRAME_BYTES,
    MAX_DESKTOP_TICKET_BYTES, MAX_OAUTH_QUERY_BYTES, MAX_OAUTH_STATE_BYTES,
    RETIRED_SOURCE_PEER_HEADER,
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
use talos_app_protocol::relay::{RelayCallbackOrigin, RelayMediaKind, RelayPreviewOrigin};
use talos_auth::Actor;
use talos_error::{ErrorCode, TalosError, TalosResult};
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
        && !is_same_origin(&server, &headers)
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct NormalizedOrigin {
    pub(super) scheme: String,
    pub(super) host: String,
    pub(super) port: u16,
}

pub(super) fn parse_origin_parts(raw: &str) -> Option<NormalizedOrigin> {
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
    let host = parsed.host_str()?.to_ascii_lowercase();
    let port = parsed.port_or_known_default()?;
    Some(NormalizedOrigin {
        scheme: parsed.scheme().to_ascii_lowercase(),
        host,
        port,
    })
}

fn single_header_str<'a>(headers: &'a HeaderMap, name: &header::HeaderName) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let first = values.next()?;
    if values.next().is_some() {
        return None;
    }
    first.to_str().ok().map(str::trim)
}

fn parse_host_header(headers: &HeaderMap) -> Option<(String, Option<u16>)> {
    let host_raw = single_header_str(headers, &header::HOST)?;
    if host_raw.is_empty()
        || host_raw
            .chars()
            .any(|ch| ch.is_whitespace() || matches!(ch, '@' | '/' | '\\' | '?' | '#' | ','))
    {
        return None;
    }
    let parsed = url::Url::parse(&format!("http://{host_raw}")).ok()?;
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.path() != "/"
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    // URL parsing removes the default HTTP port, which may be significant
    // when a trusted proxy supplies an HTTPS scheme.
    if host_raw.ends_with(':') {
        return None;
    }
    let authority: axum::http::uri::Authority = host_raw.parse().ok()?;
    Some((host, authority.port_u16()))
}

fn default_port_for_scheme(scheme: &str) -> Option<u16> {
    match scheme {
        "http" => Some(80),
        "https" => Some(443),
        _ => None,
    }
}

fn trusted_forwarded_proto(headers: &HeaderMap) -> Result<Option<String>, ()> {
    let proto_name = header::HeaderName::from_static("x-forwarded-proto");
    let mut values = headers.get_all(&proto_name).iter();
    let Some(first) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(());
    }
    let proto = first.to_str().map_err(|_| ())?.trim().to_ascii_lowercase();
    if matches!(proto.as_str(), "http" | "https") {
        Ok(Some(proto))
    } else {
        Err(())
    }
}

fn is_same_origin(server: &ConnectionsServer, headers: &HeaderMap) -> bool {
    let Some(origin_raw) = single_header_str(headers, &header::ORIGIN) else {
        return false;
    };
    if origin_raw.ends_with('/') {
        return false;
    }
    let Some(origin) = parse_origin_parts(origin_raw) else {
        return false;
    };
    let Some((req_host, req_port)) = parse_host_header(headers) else {
        return false;
    };

    if server.config.public_origin.is_some() {
        let Some(public) = server.public_origin.as_ref() else {
            return false;
        };
        if req_host != public.host || req_port.is_some_and(|port| port != public.port) {
            return false;
        }
        return origin == *public;
    }

    let expected_scheme = if server.config.trust_forwarded_proto {
        match trusted_forwarded_proto(headers) {
            Ok(Some(proto)) => proto,
            Ok(None) => listener_scheme(server),
            Err(()) => return false,
        }
    } else if let Some(cb) = server
        .callback_origin
        .as_ref()
        .filter(|cb| cb.host == req_host && req_port.is_none_or(|port| port == cb.port))
    {
        cb.scheme.clone()
    } else {
        listener_scheme(server)
    };

    let Some(expected_port) = req_port.or_else(|| default_port_for_scheme(&expected_scheme)) else {
        return false;
    };
    origin.scheme == expected_scheme && origin.host == req_host && origin.port == expected_port
}

fn listener_scheme(server: &ConnectionsServer) -> String {
    if server.config.listener_tls {
        "https".to_owned()
    } else {
        "http".to_owned()
    }
}

pub(super) fn normalize_origin(raw: &str) -> Option<String> {
    let parsed = url::Url::parse(raw.trim()).ok()?;
    let _ = parse_origin_parts(raw)?;
    Some(parsed.origin().ascii_serialization())
}

fn parse_origin_header(headers: &HeaderMap) -> Option<(String, HeaderValue)> {
    let raw = single_header_str(headers, &header::ORIGIN)?;
    if raw.ends_with('/') {
        return None;
    }
    let normalized = normalize_origin(raw)?;
    let value = HeaderValue::from_str(raw).ok()?;
    Some((normalized, value))
}

fn allowed_origin_header(server: &ConnectionsServer, headers: &HeaderMap) -> Option<HeaderValue> {
    let (normalized, value) = parse_origin_header(headers)?;
    server
        .allowed_origins
        .contains(&normalized)
        .then_some(value)
}

fn allowed_preview_origin_header(
    server: &ConnectionsServer,
    headers: &HeaderMap,
) -> Option<HeaderValue> {
    let (normalized, value) = parse_origin_header(headers)?;
    if server.allowed_origins.contains(&normalized) {
        return Some(value);
    }
    let callback_origin = server
        .config
        .callback_origin
        .as_deref()
        .and_then(normalize_origin);
    (callback_origin.as_deref() == Some(normalized.as_str())).then_some(value)
}

enum OriginDecision {
    NoOrigin,
    SameOrigin,
    Allowed(HeaderValue),
    Denied,
}

fn classify_origin(
    server: &ConnectionsServer,
    headers: &HeaderMap,
    allow_callback_origin: bool,
) -> OriginDecision {
    if !headers.contains_key(header::ORIGIN) {
        return OriginDecision::NoOrigin;
    }
    if is_same_origin(server, headers) {
        return OriginDecision::SameOrigin;
    }
    let allowed = if allow_callback_origin {
        allowed_preview_origin_header(server, headers)
    } else {
        allowed_origin_header(server, headers)
    };
    match allowed {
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

fn is_null_origin(headers: &HeaderMap) -> bool {
    let mut values = headers.get_all(header::ORIGIN).iter();
    let Some(first) = values.next() else {
        return false;
    };
    if values.next().is_some() {
        return false;
    }
    first
        .to_str()
        .ok()
        .is_some_and(|raw| raw.trim().eq_ignore_ascii_case("null"))
}

fn opaque_preview_preflight_response() -> Response {
    let mut response = StatusCode::OK.into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, HEAD, OPTIONS"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("Range"),
    );
    headers.insert(
        header::ACCESS_CONTROL_MAX_AGE,
        HeaderValue::from_static("600"),
    );
    append_vary(headers, "Origin");
    response
}

fn preflight_denied_response() -> Response {
    let mut response = StatusCode::FORBIDDEN.into_response();
    append_vary(response.headers_mut(), "Origin");
    response
}

fn finalize_origin_response(
    decision: OriginDecision,
    expose_preview_headers: bool,
    mut response: Response,
) -> Response {
    strip_cors_headers(response.headers_mut());
    match decision {
        OriginDecision::NoOrigin => response,
        OriginDecision::SameOrigin | OriginDecision::Denied => {
            append_vary(response.headers_mut(), "Origin");
            response
        }
        OriginDecision::Allowed(origin) => {
            append_vary(response.headers_mut(), "Origin");
            let headers = response.headers_mut();
            headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
            if expose_preview_headers {
                headers.insert(
                    header::ACCESS_CONTROL_EXPOSE_HEADERS,
                    HeaderValue::from_static("Content-Length, Content-Range, Accept-Ranges"),
                );
            }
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

    let decision = classify_origin(&server, request.headers(), false);
    // A configured canonical origin makes this a hosted edge. Reject before
    // dispatch so disallowed browser requests cannot mutate remote state.
    if server.public_origin.is_some() && matches!(decision, OriginDecision::Denied) {
        return preflight_denied_response();
    }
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
    finalize_origin_response(decision, false, response)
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
            let is_opaque_read_only = is_null_origin(request.headers())
                && matches!(
                    *request.method(),
                    Method::GET | Method::HEAD | Method::OPTIONS
                );
            if is_opaque_read_only && request.method() == Method::OPTIONS {
                return opaque_preview_preflight_response();
            }
            let decision = if is_opaque_read_only {
                OriginDecision::Allowed(HeaderValue::from_static("*"))
            } else {
                classify_origin(&server, request.headers(), true)
            };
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
            finalize_origin_response(decision, true, response)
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
    if let Some(preview_origin) = &server.config.preview_base_url {
        request
            .extensions_mut()
            .insert(RelayPreviewOrigin(preview_origin.clone()));
    }
    let mut response = server.relay.forward(&actor, &computer_id, request).await?;
    strip_cors_headers(response.headers_mut());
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
