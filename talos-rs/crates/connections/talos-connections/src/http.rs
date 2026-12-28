//! HTTP, WebSocket, Preview, and Relay edge adapter for `talos-connections`.

#[path = "http_edge.rs"]
mod edge;

use crate::directory::ConnectionsDirectory;
use crate::store::ConnectionsStore;
use crate::tickets::{DesktopTicketRouter, OAuthCallbackRouter, TicketRouterLimits};
use axum::extract::{FromRequestParts, Path, Query, State};
use axum::http::request::Parts;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, patch, post, put};
use axum::Router;
use serde::Serialize;
use std::collections::HashSet;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use talos_app_protocol::requests::ServerCapabilities;
use talos_auth::{
    Actor, AuthService, CloudLoginCancelRequest, CloudLoginPersistence, CloudLoginService,
    CloudLoginStartRequest, CloudLoginStartResponse, CloudLoginStatusRequest,
    CloudLoginStatusResponse, OpenModeUserService, RequestIdentity, RequestOrigin, UserService,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_relay_server::{RelayPresence, RelayServer};
use talos_types::{
    ApiResponse, AuthLogoutResponse, CloudLoginCancelResponse, ComputerListRequest, ConnectionAuth,
    ConnectionHeartbeatRequest, ConnectionRegisterRequest, CreateNodeRequest,
    RenameComputerRequest, RotateCredentialRequest, SetComputerStatusRequest, UserCurrentResponse,
    HEADER_CONNECTION_NODE_ID, PATH_CONNECTION_VERIFY,
};
use tokio_util::sync::CancellationToken;

const MAX_DESKTOP_FRAME_BYTES: usize = 64 * 1024;
const MAX_DESKTOP_TICKET_BYTES: usize = 8 * 1024;
const MAX_OAUTH_QUERY_BYTES: usize = 8 * 1024;
const MAX_OAUTH_STATE_BYTES: usize = 4 * 1024;
const COMPUTER_HEADER: &str = "x-talos-computer";
const RETIRED_SOURCE_PEER_HEADER: &str = "x-talos-source-peer";

#[derive(Debug, Clone, Default)]
pub struct ConnectionsConfig {
    pub preview_base_url: Option<String>,
    pub callback_origin: Option<String>,
    pub public_origin: Option<String>,
    pub trust_forwarded_proto: bool,
    pub listener_tls: bool,
    pub cloud_auth_url: Option<String>,
    pub allowed_origins: Vec<String>,
    pub ticket_limits: TicketRouterLimits,
}

#[cfg(test)]
pub(crate) type RouteHookFuture = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;
#[cfg(test)]
pub(crate) type RouteHook = Arc<dyn Fn() -> RouteHookFuture + Send + Sync>;

#[cfg(test)]
#[derive(Clone, Default)]
pub(crate) struct RouteTestHooks {
    pub(crate) before_lock: Option<RouteHook>,
    pub(crate) after_insert: Option<RouteHook>,
}

#[derive(Clone)]
pub struct ConnectionsServer {
    directory: Arc<ConnectionsDirectory>,
    relay: RelayServer,
    auth: Arc<dyn AuthService>,
    user_service: Option<Arc<dyn UserService>>,
    cloud_login: Option<Arc<CloudLoginService>>,
    desktop_tickets: Arc<DesktopTicketRouter>,
    oauth_callbacks: Arc<OAuthCallbackRouter>,
    webui_dir: Option<PathBuf>,
    config: ConnectionsConfig,
    allowed_origins: Arc<HashSet<String>>,
    public_origin: Option<edge::NormalizedOrigin>,
    callback_origin: Option<edge::NormalizedOrigin>,
    #[cfg(test)]
    route_test_hooks: Arc<tokio::sync::Mutex<Option<RouteTestHooks>>>,
}

struct ConnectionsRelayAuthority {
    directory: Arc<ConnectionsDirectory>,
    desktop_tickets: Arc<DesktopTicketRouter>,
    oauth_callbacks: Arc<OAuthCallbackRouter>,
    #[cfg(test)]
    route_test_hooks: Arc<tokio::sync::Mutex<Option<RouteTestHooks>>>,
}

#[async_trait::async_trait]
impl talos_relay_server::RelayAuthority for ConnectionsRelayAuthority {
    async fn authenticate_lease(
        &self,
        auth: &ConnectionAuth,
    ) -> TalosResult<talos_relay_server::RelayLeasePrincipal> {
        self.directory.authenticate_lease(auth).await
    }

    async fn revalidate_connection(
        &self,
        auth: &ConnectionAuth,
    ) -> TalosResult<talos_relay_server::RelayLeasePrincipal> {
        self.directory.revalidate_connection(auth).await
    }

    async fn lock_lifecycle(&self, node_id: &str) -> Box<dyn Send + Sync> {
        self.directory.lock_lifecycle(node_id).await
    }

    async fn authorize_target(&self, actor: &Actor, computer_id: &str) -> TalosResult<()> {
        self.directory.authorize_target(actor, computer_id).await
    }

    async fn register_response_route(
        &self,
        actor: &Actor,
        auth: &ConnectionAuth,
        registration: &talos_app_protocol::relay::RelayRouteRegistration,
    ) -> TalosResult<()> {
        #[cfg(test)]
        let hooks = self.route_test_hooks.lock().await.clone();
        #[cfg(test)]
        if let Some(before) = hooks.as_ref().and_then(|h| h.before_lock.as_ref()) {
            before().await;
        }
        let _guard = self.directory.lock_lifecycle(&auth.node_id).await;
        let principal = self.directory.authenticate_lease(auth).await?;
        if principal.node_id != auth.node_id
            || principal.cancellation.is_cancelled()
            || *principal.deadline.borrow() <= tokio::time::Instant::now()
        {
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Personal computer product connection is unavailable.",
            ));
        }
        if principal.owner_user_id != actor.user_id {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Only the Computer owner may access this Computer.",
            ));
        }
        self.directory
            .authorize_target(actor, &auth.node_id)
            .await?;
        match registration {
            talos_app_protocol::relay::RelayRouteRegistration::McpOAuthCallback {
                state_digest,
                expires_at,
            } => self.oauth_callbacks.remember_digest(
                &auth.node_id,
                &actor.user_id,
                state_digest,
                *expires_at,
            )?,
            talos_app_protocol::relay::RelayRouteRegistration::DesktopMedia {
                ticket_digest,
                media_stream_id,
                expires_at,
            } => self.desktop_tickets.remember_digest(
                &auth.node_id,
                &actor.user_id,
                ticket_digest,
                media_stream_id,
                *expires_at,
            )?,
        }
        #[cfg(test)]
        if let Some(after) = hooks.as_ref().and_then(|h| h.after_insert.as_ref()) {
            after().await;
        }
        Ok(())
    }
}

impl ConnectionsServer {
    pub fn new(
        store: ConnectionsStore,
        auth: Arc<dyn AuthService>,
        config: ConnectionsConfig,
    ) -> Self {
        let desktop_tickets = Arc::new(DesktopTicketRouter::with_limits(config.ticket_limits));
        let oauth_callbacks = Arc::new(OAuthCallbackRouter::with_limits(config.ticket_limits));
        let tickets = Arc::clone(&desktop_tickets);
        let callbacks = Arc::clone(&oauth_callbacks);
        let presence = RelayPresence::new();
        let directory = Arc::new(
            ConnectionsDirectory::new(store, presence.clone()).with_revocation_callback(Arc::new(
                move |computer_id| {
                    tickets.revoke_computer(computer_id);
                    callbacks.revoke_computer(computer_id);
                },
            )),
        );
        #[cfg(test)]
        let route_test_hooks = Arc::new(tokio::sync::Mutex::new(None));
        let authority = Arc::new(ConnectionsRelayAuthority {
            directory: directory.clone(),
            desktop_tickets: desktop_tickets.clone(),
            oauth_callbacks: oauth_callbacks.clone(),
            #[cfg(test)]
            route_test_hooks: route_test_hooks.clone(),
        });
        let relay = RelayServer::with_presence(authority, presence);
        let allowed_origins = Arc::new(
            config
                .allowed_origins
                .iter()
                .filter_map(|origin| edge::normalize_origin(origin))
                .collect(),
        );
        let public_origin = config
            .public_origin
            .as_deref()
            .and_then(edge::parse_origin_parts);
        let callback_origin = config
            .callback_origin
            .as_deref()
            .and_then(edge::parse_origin_parts);
        Self {
            directory,
            relay,
            auth,
            user_service: None,
            cloud_login: None,
            desktop_tickets,
            oauth_callbacks,
            webui_dir: None,
            config,
            allowed_origins,
            public_origin,
            callback_origin,
            #[cfg(test)]
            route_test_hooks,
        }
    }

    #[cfg(test)]
    pub(crate) async fn set_route_test_hooks(&self, hooks: Option<RouteTestHooks>) {
        *self.route_test_hooks.lock().await = hooks;
    }

    #[must_use]
    pub fn with_relay_validation_interval(mut self, interval: Duration) -> Self {
        self.relay = self.relay.with_validation_interval(interval);
        self
    }

    #[must_use]
    pub fn with_user_service(mut self, user_service: Arc<dyn UserService>) -> Self {
        self.user_service = Some(user_service);
        self
    }

    #[must_use]
    pub fn with_cloud_login(mut self, cloud_login: Arc<CloudLoginService>) -> Self {
        self.cloud_login = Some(cloud_login);
        self
    }

    #[must_use]
    pub fn with_webui_dir(mut self, dir: Option<PathBuf>) -> Self {
        self.webui_dir = dir;
        self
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
            .route("/v1/capabilities", get(capabilities_handler))
            .route("/v1/user", get(current_user_handler))
            .route("/v1/auth/logout", post(logout_handler))
            .route("/v1/auth/login/start", post(start_cloud_login_handler))
            .route("/v1/auth/login/status", get(cloud_login_status_handler))
            .route("/v1/auth/login/cancel", post(cancel_cloud_login_handler))
            .route("/v1/connections/register", post(register_handler))
            .route(PATH_CONNECTION_VERIFY, post(verify_handler))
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
            .route(
                "/v1/mcp/oauth/callback",
                get(edge::mcp_oauth_callback_handler),
            )
            .route("/v1/desktop/stream", get(edge::desktop_stream_handler))
            .fallback(edge::relay_fallback)
            .with_state(self.clone())
            .merge(self.relay.routes(shutdown))
            .layer(axum::middleware::from_fn_with_state(
                self.clone(),
                edge::edge_origin_policy,
            ))
            .layer(axum::middleware::from_fn_with_state(
                self.clone(),
                edge::preview_origin_isolation,
            ))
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

    async fn authenticate_identity(&self, headers: &HeaderMap) -> TalosResult<RequestIdentity> {
        self.auth
            .verify_access_token(&extract_bearer_token(headers)?)
            .await
    }

    async fn authenticate_actor(&self, headers: &HeaderMap) -> TalosResult<Actor> {
        let identity = self.authenticate_identity(headers).await?;
        Ok(actor_from_identity(&identity))
    }

    fn cloud_login(&self) -> TalosResult<&Arc<CloudLoginService>> {
        self.cloud_login.as_ref().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Cloud login service is not configured.",
            )
        })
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

struct AuthIdentity(RequestIdentity);
#[axum::async_trait]
impl FromRequestParts<ConnectionsServer> for AuthIdentity {
    type Rejection = ApiError;
    async fn from_request_parts(
        parts: &mut Parts,
        server: &ConnectionsServer,
    ) -> Result<Self, Self::Rejection> {
        Ok(Self(server.authenticate_identity(&parts.headers).await?))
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
        .with_request_origin(RequestOrigin::Remote);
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

async fn health_handler(State(server): State<ConnectionsServer>) -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "status": "healthy",
        "service": "talos-connections",
        "timestamp": chrono::Utc::now().to_rfc3339(),
        "auth_enabled": true,
        "cloud_auth_url": server.config.cloud_auth_url,
    }))
}

async fn capabilities_handler() -> Json<ApiResponse<ServerCapabilities>> {
    api_success(ServerCapabilities {
        relay: true,
        session_artifacts: false,
        swarm: false,
    })
}

async fn current_user_handler(
    State(server): State<ConnectionsServer>,
    AuthIdentity(identity): AuthIdentity,
) -> Result<Json<ApiResponse<UserCurrentResponse>>, ApiError> {
    let user = match server.user_service.as_ref() {
        Some(user_service) => user_service.get_current_user(&identity).await?,
        None => OpenModeUserService.get_current_user(&identity).await?,
    };
    Ok(api_success(UserCurrentResponse { user }))
}

async fn logout_handler(
    State(server): State<ConnectionsServer>,
    AuthIdentity(identity): AuthIdentity,
) -> Result<Json<ApiResponse<AuthLogoutResponse>>, ApiError> {
    server.auth.logout(&identity).await?;
    server.oauth_callbacks.revoke_owner(&identity.user_id);
    server.desktop_tickets.revoke_owner(&identity.user_id);
    Ok(api_success(AuthLogoutResponse { success: true }))
}

async fn start_cloud_login_handler(
    State(server): State<ConnectionsServer>,
    Json(request): Json<CloudLoginStartRequest>,
) -> Result<Json<ApiResponse<CloudLoginStartResponse>>, ApiError> {
    let response = server
        .cloud_login()?
        .start(request, CloudLoginPersistence::None)
        .await?;
    Ok(api_success(response))
}

async fn cloud_login_status_handler(
    State(server): State<ConnectionsServer>,
    Query(request): Query<CloudLoginStatusRequest>,
) -> Result<Json<ApiResponse<CloudLoginStatusResponse>>, ApiError> {
    let response = server
        .cloud_login()?
        .status(request, server.auth.as_ref())
        .await?;
    Ok(api_success(response))
}

async fn cancel_cloud_login_handler(
    State(server): State<ConnectionsServer>,
    Json(request): Json<CloudLoginCancelRequest>,
) -> Result<Json<ApiResponse<CloudLoginCancelResponse>>, ApiError> {
    server.cloud_login()?.cancel(request).await?;
    Ok(api_success(CloudLoginCancelResponse { success: true }))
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

async fn verify_handler(
    State(server): State<ConnectionsServer>,
    ConnAuth(auth): ConnAuth,
) -> Result<Response, ApiError> {
    Ok(no_store_success(
        server.directory.verify_credential(&auth).await?,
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
    Json(raw): Json<serde_json::Value>,
) -> Result<Response, ApiError> {
    if raw.get("endpoint").is_some_and(|value| !value.is_null()) {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Computer endpoint is not supported.",
        )
        .into());
    }
    let req: CreateNodeRequest = serde_json::from_value(raw).map_err(|_| {
        TalosError::new(
            ErrorCode::InvalidRequest,
            "Computer creation request is invalid.",
        )
    })?;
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
