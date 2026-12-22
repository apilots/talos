//! HTTP, WebSocket, Preview, and Relay edge adapter for `talos-connections`.

use crate::directory::ConnectionsDirectory;
use crate::store::ConnectionsStore;
use crate::tickets::{DesktopTicketRouter, OAuthCallbackRouter, PreviewSubdomainRoute};
use axum::body::Body;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{FromRequestParts, Path, Query, RawQuery, State};
use axum::http::request::Parts;
use axum::http::{header, HeaderMap, HeaderValue, Method, Request, StatusCode, Uri};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, patch, post, put};
use axum::Router;
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use talos_app_protocol::relay::{RelayCallbackOrigin, RelayMediaKind};
use talos_auth::{Actor, AuthService, ProductRequestOrigin, RequestIdentity};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_relay_server::RelayServer;
use talos_types::{
    ApiResponse, ComputerListRequest, ConnectionAuth, ConnectionHeartbeatRequest,
    ConnectionRegisterRequest, CreateNodeRequest, DesktopViewGrant, FilePreviewDescriptor,
    McpAuthenticationStartResponse, RenameComputerRequest, RotateCredentialRequest,
    SetComputerStatusRequest, HEADER_CONNECTION_NODE_ID,
};
use tokio_util::sync::CancellationToken;

const MAX_PRODUCT_OP_BODY_BYTES: usize = 64 * 1024;
const MAX_DESKTOP_FRAME_BYTES: usize = 64 * 1024;
const MAX_DESKTOP_TICKET_BYTES: usize = 8 * 1024;
const MAX_OAUTH_QUERY_BYTES: usize = 8 * 1024;
const MAX_OAUTH_STATE_BYTES: usize = 4 * 1024;
const PRODUCT_OPERATION_HEADER: &str = "x-talos-product-operation";
const COMPUTER_HEADER: &str = "x-talos-computer";
const RETIRED_SOURCE_PEER_HEADER: &str = "x-talos-source-peer";

#[derive(Debug, Clone, Default)]
pub struct ConnectionsConfig {
    pub preview_base_url: Option<String>,
    pub callback_origin: Option<String>,
    pub auth_disabled: bool,
}

#[derive(Clone)]
pub struct ConnectionsServer {
    directory: Arc<ConnectionsDirectory>,
    relay: RelayServer,
    auth: Arc<dyn AuthService>,
    desktop_tickets: Arc<DesktopTicketRouter>,
    oauth_callbacks: Arc<OAuthCallbackRouter>,
    config: ConnectionsConfig,
}

impl ConnectionsServer {
    pub fn new(
        store: ConnectionsStore,
        auth: Arc<dyn AuthService>,
        config: ConnectionsConfig,
    ) -> Self {
        let desktop_tickets = Arc::new(DesktopTicketRouter::new());
        let oauth_callbacks = Arc::new(OAuthCallbackRouter::new());
        let tickets = Arc::clone(&desktop_tickets);
        let callbacks = Arc::clone(&oauth_callbacks);
        let directory = Arc::new(ConnectionsDirectory::new(store).with_revocation_callback(
            Arc::new(move |computer_id| {
                tickets.revoke_computer(computer_id);
                callbacks.revoke_computer(computer_id);
            }),
        ));
        let relay = RelayServer::new(directory.clone());
        Self {
            directory,
            relay,
            auth,
            desktop_tickets,
            oauth_callbacks,
            config,
        }
    }

    pub fn directory(&self) -> &Arc<ConnectionsDirectory> {
        &self.directory
    }
    pub fn relay(&self) -> &RelayServer {
        &self.relay
    }
    pub fn desktop_tickets(&self) -> &Arc<DesktopTicketRouter> {
        &self.desktop_tickets
    }
    pub fn oauth_callbacks(&self) -> &Arc<OAuthCallbackRouter> {
        &self.oauth_callbacks
    }

    pub fn router(&self, shutdown: CancellationToken) -> Router {
        Router::new()
            .route("/health", get(health_handler))
            .route("/v1/connections/register", post(register_handler))
            .route("/v1/connections/renew-lease", post(renew_lease_handler))
            .route("/v1/connections/heartbeat", post(heartbeat_handler))
            .route("/v1/connections/unregister", post(unregister_handler))
            .route(
                "/v1/computers",
                get(list_computers_handler).post(create_computer_handler),
            )
            .route(
                "/v1/computers/:node_id",
                get(get_computer_handler).delete(delete_computer_handler),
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
                post(rotate_credential_handler),
            )
            .route("/v1/mcp/oauth/callback", get(mcp_oauth_callback_handler))
            .route("/v1/desktop/stream", get(desktop_stream_handler))
            .fallback(relay_fallback)
            .with_state(self.clone())
            .merge(self.relay.routes(shutdown))
    }

    pub async fn serve(&self, addr: SocketAddr, shutdown: CancellationToken) -> TalosResult<()> {
        let listener = tokio::net::TcpListener::bind(addr).await.map_err(|e| {
            TalosError::internal_with_source("Failed to bind connections listener.", e)
        })?;
        axum::serve(listener, self.router(shutdown.clone()))
            .with_graceful_shutdown(async move {
                shutdown.cancelled().await;
            })
            .await
            .map_err(|e| {
                TalosError::internal_with_source("Connections HTTP server exited with error.", e)
            })
    }

    async fn authenticate_actor(&self, headers: &HeaderMap) -> TalosResult<Actor> {
        let identity = if self.config.auth_disabled {
            RequestIdentity::auth_disabled()
        } else {
            self.auth
                .verify_access_token(&extract_bearer_token(headers)?)
                .await?
        };
        Ok(actor_from_identity(&identity))
    }
}

struct ApiError(TalosError);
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

struct ConnAuth(ConnectionAuth);
#[axum::async_trait]
impl FromRequestParts<ConnectionsServer> for ConnAuth {
    type Rejection = ApiError;
    async fn from_request_parts(
        parts: &mut Parts,
        _: &ConnectionsServer,
    ) -> Result<Self, Self::Rejection> {
        let node_id = parts
            .headers
            .get(HEADER_CONNECTION_NODE_ID)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::Unauthenticated,
                    "Missing connection node identity.",
                )
            })?
            .to_owned();
        Ok(Self(ConnectionAuth {
            node_id,
            token: extract_bearer_token(&parts.headers)?,
        }))
    }
}

struct AuthActor(Actor);
#[axum::async_trait]
impl FromRequestParts<ConnectionsServer> for AuthActor {
    type Rejection = ApiError;
    async fn from_request_parts(
        parts: &mut Parts,
        server: &ConnectionsServer,
    ) -> Result<Self, Self::Rejection> {
        Ok(Self(server.authenticate_actor(&parts.headers).await?))
    }
}

fn api_success<T: Serialize>(data: T) -> Json<ApiResponse<T>> {
    Json(ApiResponse::success(data))
}
fn no_store_success<T: Serialize>(data: T) -> Response {
    (
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        api_success(data),
    )
        .into_response()
}

fn status_for_error_code(code: ErrorCode) -> StatusCode {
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

fn actor_from_identity(identity: &RequestIdentity) -> Actor {
    let actor = Actor::regular(identity.user_id.clone())
        .with_username(identity.username.clone())
        .with_role(identity.role)
        .with_user_type(identity.user_type)
        .with_auth_disabled(identity.auth_disabled)
        .with_request_origin(ProductRequestOrigin::RemoteProduct);
    match identity.access_token.clone() {
        Some(token) => actor.with_access_token(token),
        None => actor,
    }
}

fn extract_bearer_token(headers: &HeaderMap) -> TalosResult<String> {
    let value = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| TalosError::new(ErrorCode::Unauthenticated, "Missing bearer token."))?;
    value
        .strip_prefix("Bearer ")
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| TalosError::new(ErrorCode::Unauthenticated, "Invalid bearer token."))
}

async fn health_handler() -> Json<ApiResponse<serde_json::Value>> {
    api_success(serde_json::json!({ "status": "ok" }))
}

async fn register_handler(
    State(server): State<ConnectionsServer>,
    ConnAuth(auth): ConnAuth,
    Json(req): Json<ConnectionRegisterRequest>,
) -> Result<Response, ApiError> {
    Ok(no_store_success(
        server.directory.register(&auth, req).await?,
    ))
}

async fn renew_lease_handler(
    State(server): State<ConnectionsServer>,
    ConnAuth(auth): ConnAuth,
) -> Result<Response, ApiError> {
    Ok(no_store_success(server.directory.renew_lease(&auth).await?))
}

async fn heartbeat_handler(
    State(server): State<ConnectionsServer>,
    ConnAuth(auth): ConnAuth,
    Json(req): Json<ConnectionHeartbeatRequest>,
) -> Result<Response, ApiError> {
    Ok(api_success(server.directory.heartbeat(&auth, req.health).await?).into_response())
}

async fn unregister_handler(
    State(server): State<ConnectionsServer>,
    ConnAuth(auth): ConnAuth,
) -> Result<Response, ApiError> {
    Ok(api_success(server.directory.unregister(&auth).await?).into_response())
}

async fn list_computers_handler(
    State(server): State<ConnectionsServer>,
    AuthActor(actor): AuthActor,
    Query(req): Query<ComputerListRequest>,
) -> Result<Response, ApiError> {
    Ok(api_success(server.directory.list_computers(&actor, req).await?).into_response())
}

async fn create_computer_handler(
    State(server): State<ConnectionsServer>,
    AuthActor(actor): AuthActor,
    Json(req): Json<CreateNodeRequest>,
) -> Result<Response, ApiError> {
    Ok(no_store_success(
        server.directory.create_computer(&actor, req).await?,
    ))
}

async fn get_computer_handler(
    State(server): State<ConnectionsServer>,
    AuthActor(actor): AuthActor,
    Path(node_id): Path<String>,
) -> Result<Response, ApiError> {
    Ok(api_success(server.directory.get_computer(&actor, &node_id).await?).into_response())
}

async fn rename_computer_handler(
    State(server): State<ConnectionsServer>,
    AuthActor(actor): AuthActor,
    Path(node_id): Path<String>,
    Json(mut req): Json<RenameComputerRequest>,
) -> Result<Response, ApiError> {
    req.node_id = node_id;
    Ok(api_success(server.directory.rename_computer(&actor, req).await?).into_response())
}

async fn set_computer_status_handler(
    State(server): State<ConnectionsServer>,
    AuthActor(actor): AuthActor,
    Path(node_id): Path<String>,
    Json(mut req): Json<SetComputerStatusRequest>,
) -> Result<Response, ApiError> {
    req.node_id = node_id;
    Ok(api_success(server.directory.set_computer_status(&actor, req).await?).into_response())
}

async fn delete_computer_handler(
    State(server): State<ConnectionsServer>,
    AuthActor(actor): AuthActor,
    Path(node_id): Path<String>,
) -> Result<Response, ApiError> {
    Ok(api_success(server.directory.delete_computer(&actor, &node_id).await?).into_response())
}

async fn rotate_credential_handler(
    State(server): State<ConnectionsServer>,
    AuthActor(actor): AuthActor,
    Path(node_id): Path<String>,
    Json(req): Json<RotateCredentialRequest>,
) -> Result<Response, ApiError> {
    Ok(no_store_success(
        server
            .directory
            .rotate_credential(&actor, &node_id, req.expires_at)
            .await?,
    ))
}

async fn mcp_oauth_callback_handler(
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
struct DesktopStreamQuery {
    stream_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DesktopTicketMessage {
    ticket: String,
    #[serde(rename = "accessToken")]
    access_token: Option<String>,
}

async fn desktop_stream_handler(
    State(server): State<ConnectionsServer>,
    Query(query): Query<DesktopStreamQuery>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<Response, StatusCode> {
    if headers.contains_key(header::ORIGIN) && !same_origin(&headers) {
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
        let msg = tokio::time::timeout(Duration::from_secs(5), socket.recv()).await
            .map_err(|_| desktop_denied())?.ok_or_else(desktop_denied)?.map_err(|_| desktop_denied())?;
        let Message::Text(text) = msg else { return Err(desktop_denied()); };
        if text.len() > MAX_DESKTOP_TICKET_BYTES { return Err(desktop_denied()); }
        let ticket_msg: DesktopTicketMessage = serde_json::from_str(&text).map_err(|_| desktop_denied())?;
        let actor = if server.config.auth_disabled {
            actor_from_identity(&RequestIdentity::auth_disabled())
        } else {
            let token = ticket_msg.access_token.as_deref().map(str::trim).filter(|t| !t.is_empty()).ok_or_else(desktop_denied)?;
            actor_from_identity(&server.auth.verify_access_token(token).await?)
        };
        let route = server.desktop_tickets.consume(&actor, &ticket_msg.ticket, expected_stream_id.as_deref())?;
        let mut media = server.relay
            .open_media(&actor, &route.computer_id, route.stream_id, ticket_msg.ticket, RelayMediaKind::Desktop).await?;
        loop {
            tokio::select! {
                _ = media.cancel.cancelled() => break,
                incoming = socket.recv() => {
                    let Some(incoming) = incoming else { break; };
                    match incoming.map_err(|_| desktop_denied())? {
                        Message::Binary(bytes) if !bytes.is_empty() && bytes.len() <= MAX_DESKTOP_FRAME_BYTES => {
                            tokio::time::timeout(Duration::from_secs(2), media.tx.send(bytes)).await
                                .map_err(|_| desktop_denied())?.map_err(|_| desktop_denied())?;
                        }
                        Message::Close(_) => break,
                        Message::Ping(_) | Message::Pong(_) => {}
                        _ => return Err(desktop_denied()),
                    }
                }
                outgoing = media.rx.recv() => {
                    let Some(outgoing) = outgoing else { break; };
                    tokio::time::timeout(Duration::from_secs(2), socket.send(Message::Binary(outgoing?.to_vec()))).await
                        .map_err(|_| desktop_denied())?.map_err(|_| desktop_denied())?;
                }
            }
        }
        Ok(())
    }.await;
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

async fn relay_fallback(
    State(server): State<ConnectionsServer>,
    mut request: Request<Body>,
) -> Result<Response, ApiError> {
    if let Some(label) =
        match_preview_host(server.config.preview_base_url.as_deref(), request.headers())
    {
        if let Some(route) = PreviewSubdomainRoute::from_host_label(&label)? {
            *request.uri_mut() = rewrite_preview_uri(request.uri(), &route.preview_id())?;
            return server
                .relay
                .forward_preview(&route.computer_id(), request)
                .await
                .map_err(ApiError);
        }
    }
    if request.headers().contains_key(RETIRED_SOURCE_PEER_HEADER) {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Retired peer routing header is not supported.",
        )
        .into());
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
    let operation = response.headers_mut().remove(PRODUCT_OPERATION_HEADER);
    if response.status().is_success() {
        if let Some(op) = operation.as_ref().and_then(|v| v.to_str().ok()) {
            response =
                handle_product_operation(&server, &actor, &computer_id, op, response).await?;
        }
    }
    Ok(response)
}

fn match_preview_host(preview_base_url: Option<&str>, headers: &HeaderMap) -> Option<String> {
    let base = url::Url::parse(preview_base_url?).ok()?;
    let base_host = base.host_str()?;
    let host_header = headers.get(header::HOST)?.to_str().ok()?;
    let incoming = url::Url::parse(&format!("{}://{host_header}", base.scheme())).ok()?;
    if !incoming.username().is_empty()
        || incoming.password().is_some()
        || incoming.port_or_known_default() != base.port_or_known_default()
    {
        return None;
    }
    Some(
        incoming
            .host_str()?
            .strip_suffix(&format!(".{base_host}"))?
            .to_owned(),
    )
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
