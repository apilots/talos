//! HTTP, WebSocket, Preview, and Relay edge adapter for `talos-connections`.

#[path = "control/continuations.rs"]
mod continuations;
#[path = "http_edge.rs"]
mod edge;
#[path = "control/relay_authority.rs"]
mod relay_authority;
use crate::directory::ConnectionsDirectory;
pub(crate) use crate::http_routes::response::{api_success, no_store_success, ApiError};
use crate::store::ConnectionsStore;
use crate::tickets::{DesktopTicketRouter, OAuthCallbackRouter, TicketRouterLimits};
use axum::extract::{FromRequestParts, Path, Query, State};
use axum::http::request::Parts;
use axum::http::{header, HeaderMap};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, patch, post, put};
use axum::Router;
use relay_authority::ConnectionsRelayAuthority;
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
use talos_relay_server::{RelayAuthority, RelayPresence, RelayServer};
use talos_types::{
    ApiResponse, AuthLogoutResponse, CloudLoginCancelResponse, ComputerListRequest, ConnectionAuth,
    ConnectionHeartbeatRequest, ConnectionRegisterRequest, CreateNodeRequest,
    DeploymentRouteConfig, PublicForwarderKind, RenameComputerRequest, RotateCredentialRequest,
    SetComputerStatusRequest, UserCurrentResponse, HEADER_CONNECTION_NODE_ID,
    PATH_CONNECTION_VERIFY,
};
use tokio_util::sync::CancellationToken;

const COMPUTER_HEADER: &str = "x-talos-computer";
const RETIRED_SOURCE_PEER_HEADER: &str = "x-talos-source-peer";

#[derive(Debug, Clone, Default)]
pub struct ConnectionsConfig {
    pub preview_base_url: Option<String>,
    pub callback_origin: Option<String>,
    pub public_origin: Option<String>,
    pub trust_forwarded_proto: bool,
    pub listener_tls: bool,
    pub auth_issuer: Option<String>,
    pub cloud_auth_url: Option<String>,
    pub allowed_origins: Vec<String>,
    pub ticket_limits: TicketRouterLimits,
    pub public_forwarder: Option<PublicForwarderKind>,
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
    pub(crate) route_control: Arc<std::sync::RwLock<Option<Arc<crate::http_routes::RouteControl>>>>,
    #[cfg(test)]
    route_test_hooks: Arc<tokio::sync::Mutex<Option<RouteTestHooks>>>,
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
        let route_control = Arc::new(std::sync::RwLock::new(
            crate::http_routes::initial_route_control(&config),
        ));
        let route_control_revoker = Arc::clone(&route_control);
        let route_control_availability = Arc::clone(&route_control);
        let presence = RelayPresence::new();
        let directory = Arc::new(
            ConnectionsDirectory::new(store, presence.clone())
                .with_route_availability(config.public_forwarder, route_control_availability)
                .with_revocation_callback(Arc::new(move |computer_id| {
                    tickets.revoke_computer(computer_id);
                    callbacks.revoke_computer(computer_id);
                    if let Some(rc) = route_control_revoker
                        .read()
                        .expect("route control lock")
                        .as_ref()
                    {
                        rc.invalidate_computer(computer_id);
                    }
                })),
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
            route_control,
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
    pub(crate) fn auth(&self) -> &Arc<dyn AuthService> {
        &self.auth
    }
    pub(crate) fn config(&self) -> &ConnectionsConfig {
        &self.config
    }

    pub fn native_forwarding_enabled(&self) -> bool {
        !matches!(
            self.config.public_forwarder,
            Some(PublicForwarderKind::Cloudflare)
        )
    }

    pub fn capabilities(&self) -> ServerCapabilities {
        match self.config.public_forwarder {
            None => ServerCapabilities {
                relay: true,
                session_artifacts: false,
                swarm: false,
                computer_routes: None,
            },
            Some(public_forwarder) => {
                let relay_advertised = matches!(public_forwarder, PublicForwarderKind::Native);
                let route_config = DeploymentRouteConfig {
                    public_forwarder,
                    relay_advertised,
                    lan_direct_enabled: true,
                    native_control_enabled: false,
                };
                let computer_routes = route_config
                    .to_capabilities()
                    .expect("validated static deployment route config");
                ServerCapabilities {
                    relay: relay_advertised,
                    session_artifacts: false,
                    swarm: false,
                    computer_routes: Some(computer_routes),
                }
            }
        }
    }

    pub fn router(&self, shutdown: CancellationToken) -> Router {
        // Axum clones state in the middleware and each extractor.
        // Share a single immutable configuration snapshot across the router.
        let server = Arc::new(self.clone());
        if let Some(control) = self.route_control() {
            if control.public_forwarder() == talos_types::PublicForwarderKind::Cloudflare {
                if let Some(mgr) = control.tunnel_lifecycle() {
                    mgr.start_dispatch(
                        self.directory.clone(),
                        control.authority().clone(),
                        shutdown.clone(),
                    );
                }
            }
        }
        let control = Router::new()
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
            );
        let control = if self.config.public_forwarder.is_some() {
            crate::http_routes::mount_routes(control)
        } else {
            control
        };
        // A literal local identity query is a signed Host operation, never a directory id.
        let control = if self.config.public_forwarder == Some(PublicForwarderKind::Native) {
            control.route("/v1/computers/local", get(edge::relay_fallback))
        } else {
            control
        };
        let router = if self.native_forwarding_enabled() {
            control
                .route(
                    "/v1/mcp/oauth/callback",
                    get(continuations::mcp_oauth_callback_handler),
                )
                .route(
                    "/v1/desktop/stream",
                    get(continuations::desktop_stream_handler),
                )
                .fallback(edge::relay_fallback)
                .with_state(Arc::clone(&server))
                .merge(self.relay.routes(shutdown))
        } else {
            control
                .fallback(cloudflare_fallback)
                .with_state(Arc::clone(&server))
        };
        router.layer(axum::middleware::from_fn_with_state(
            server,
            edge::origin_policy,
        ))
    }

    pub async fn serve(&self, addr: SocketAddr, shutdown: CancellationToken) -> TalosResult<()> {
        let listener = tokio::net::TcpListener::bind(addr).await.map_err(|e| {
            TalosError::internal_with_source("Failed to bind connections listener.", e)
        })?;
        axum::serve(listener, self.router(shutdown.clone()))
            .tcp_nodelay(true)
            .with_graceful_shutdown(async move {
                shutdown.cancelled().await;
            })
            .await
            .map_err(|e| {
                TalosError::internal_with_source("Connections HTTP server exited with error.", e)
            })
    }

    pub(crate) async fn authenticate_identity(
        &self,
        headers: &HeaderMap,
    ) -> TalosResult<RequestIdentity> {
        self.authenticate_token(extract_bearer_token(headers)?)
            .await
    }

    async fn authenticate_token(&self, token: &str) -> TalosResult<RequestIdentity> {
        let fp = self
            .config
            .public_forwarder
            .is_some()
            .then(|| crate::http_routes::proof_fingerprint(token));
        if let (Some(control), Some(fp)) = (self.route_control(), fp.as_deref()) {
            if control.is_proof_revoked(fp) {
                return Err(TalosError::new(
                    ErrorCode::PermissionDenied,
                    "Authentication proof has been revoked.",
                ));
            }
        }
        let identity = self.auth.verify_access_token(token).await?;
        if let (Some(control), Some(fp)) = (self.route_control(), fp.as_deref()) {
            control
                .ensure_session_not_revoked(self, &identity.user_id, fp)
                .await?;
        }
        Ok(identity)
    }

    async fn authenticate_actor(&self, headers: &HeaderMap) -> TalosResult<Actor> {
        let identity = self.authenticate_identity(headers).await?;
        if headers.contains_key(crate::http_routes::HEADER_NEGOTIATED_NATIVE_FALLBACK) {
            let control = self.route_control().ok_or_else(|| {
                TalosError::new(
                    ErrorCode::PermissionDenied,
                    "Negotiated Native fallback cannot enforce device policy.",
                )
            })?;
            control
                .enforce_native_fallback_policy(self, headers, &identity)
                .await?;
        }
        Ok(actor_from_identity(identity))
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

pub(crate) struct ConnAuth(pub(crate) ConnectionAuth);
#[axum::async_trait]
impl FromRequestParts<Arc<ConnectionsServer>> for ConnAuth {
    type Rejection = ApiError;
    async fn from_request_parts(
        parts: &mut Parts,
        _: &Arc<ConnectionsServer>,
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
            token: extract_bearer_token(&parts.headers)?.to_owned(),
        }))
    }
}

struct AuthActor(Actor);
#[axum::async_trait]
impl FromRequestParts<Arc<ConnectionsServer>> for AuthActor {
    type Rejection = ApiError;
    async fn from_request_parts(
        parts: &mut Parts,
        server: &Arc<ConnectionsServer>,
    ) -> Result<Self, Self::Rejection> {
        Ok(Self(server.authenticate_actor(&parts.headers).await?))
    }
}

pub(crate) struct AuthIdentity(pub(crate) RequestIdentity);
#[axum::async_trait]
impl FromRequestParts<Arc<ConnectionsServer>> for AuthIdentity {
    type Rejection = ApiError;
    async fn from_request_parts(
        parts: &mut Parts,
        server: &Arc<ConnectionsServer>,
    ) -> Result<Self, Self::Rejection> {
        Ok(Self(server.authenticate_identity(&parts.headers).await?))
    }
}

pub(crate) fn actor_from_identity(identity: RequestIdentity) -> Actor {
    let actor = Actor::regular(identity.user_id)
        .with_username(identity.username)
        .with_role(identity.role)
        .with_user_type(identity.user_type)
        .with_auth_disabled(identity.auth_disabled)
        .with_request_origin(RequestOrigin::Remote);
    match identity.access_token {
        Some(token) => actor.with_access_token(token),
        None => actor,
    }
}

pub(crate) fn extract_bearer_token(headers: &HeaderMap) -> TalosResult<&str> {
    let value = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| TalosError::new(ErrorCode::Unauthenticated, "Missing bearer token."))?;
    value
        .strip_prefix("Bearer ")
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .ok_or_else(|| TalosError::new(ErrorCode::Unauthenticated, "Invalid bearer token."))
}

async fn health_handler(State(server): State<Arc<ConnectionsServer>>) -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "status": "healthy",
        "service": "talos-connections",
        "timestamp": chrono::Utc::now().to_rfc3339(),
        "auth_enabled": true,
        "cloud_auth_url": server.config.cloud_auth_url,
    }))
}

async fn capabilities_handler(
    State(server): State<Arc<ConnectionsServer>>,
) -> Json<ApiResponse<ServerCapabilities>> {
    api_success(server.capabilities())
}

async fn cloudflare_fallback(
    State(server): State<Arc<ConnectionsServer>>,
    request: axum::http::Request<axum::body::Body>,
) -> Result<Response, ApiError> {
    if request.headers().contains_key(RETIRED_SOURCE_PEER_HEADER) {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Retired peer routing header is not supported.",
        )
        .into());
    }
    if let Some(webui_dir) = server.webui_dir.as_deref() {
        if edge::should_serve_webui(&request) {
            return edge::serve_webui_static(webui_dir, request).await;
        }
    }
    let path = request.uri().path();
    if path == "/talos/product/connect"
        || path == "/v1/mcp/oauth/callback"
        || path == "/v1/desktop/stream"
        || request.headers().contains_key(COMPUTER_HEADER)
    {
        return Err(TalosError::new(
            ErrorCode::ServiceUnavailable,
            "Native relay forwarding is disabled in Cloudflare forwarder mode.",
        )
        .into());
    }
    Err(TalosError::new(
        ErrorCode::ResourceNotFound,
        "Route is not available in Cloudflare forwarder mode.",
    )
    .into())
}

async fn current_user_handler(
    State(server): State<Arc<ConnectionsServer>>,
    AuthIdentity(identity): AuthIdentity,
) -> Result<Json<ApiResponse<UserCurrentResponse>>, ApiError> {
    let user = match server.user_service.as_ref() {
        Some(user_service) => user_service.get_current_user(&identity).await?,
        None => OpenModeUserService.get_current_user(&identity).await?,
    };
    Ok(api_success(UserCurrentResponse { user }))
}

async fn logout_handler(
    State(server): State<Arc<ConnectionsServer>>,
    AuthIdentity(identity): AuthIdentity,
    headers: HeaderMap,
) -> Result<Json<ApiResponse<AuthLogoutResponse>>, ApiError> {
    let raw_token = extract_bearer_token(&headers).ok();
    if let Some(token) = raw_token.or(identity.access_token.as_deref()) {
        server.auth.invalidate_access_token(token);
    }
    server.oauth_callbacks.revoke_owner(&identity.user_id);
    server.desktop_tickets.revoke_owner(&identity.user_id);
    if let Some(control) = server.route_control() {
        control.invalidate_for_logout(&identity, raw_token);
    }
    server.auth.logout(&identity).await?;
    Ok(api_success(AuthLogoutResponse { success: true }))
}

async fn start_cloud_login_handler(
    State(server): State<Arc<ConnectionsServer>>,
    Json(request): Json<CloudLoginStartRequest>,
) -> Result<Json<ApiResponse<CloudLoginStartResponse>>, ApiError> {
    let response = server
        .cloud_login()?
        .start(request, CloudLoginPersistence::None)
        .await?;
    Ok(api_success(response))
}

async fn cloud_login_status_handler(
    State(server): State<Arc<ConnectionsServer>>,
    Query(request): Query<CloudLoginStatusRequest>,
) -> Result<Json<ApiResponse<CloudLoginStatusResponse>>, ApiError> {
    let response = server
        .cloud_login()?
        .status(request, server.auth.as_ref())
        .await?;
    Ok(api_success(response))
}

async fn cancel_cloud_login_handler(
    State(server): State<Arc<ConnectionsServer>>,
    Json(request): Json<CloudLoginCancelRequest>,
) -> Result<Json<ApiResponse<CloudLoginCancelResponse>>, ApiError> {
    server.cloud_login()?.cancel(request).await?;
    Ok(api_success(CloudLoginCancelResponse { success: true }))
}

async fn register_handler(
    State(server): State<Arc<ConnectionsServer>>,
    ConnAuth(auth): ConnAuth,
    Json(req): Json<ConnectionRegisterRequest>,
) -> Result<Response, ApiError> {
    Ok(no_store_success(
        server.directory.register(&auth, req).await?,
    ))
}

async fn verify_handler(
    State(server): State<Arc<ConnectionsServer>>,
    ConnAuth(auth): ConnAuth,
) -> Result<Response, ApiError> {
    Ok(no_store_success(
        server.directory.verify_credential(&auth).await?,
    ))
}

async fn renew_lease_handler(
    State(server): State<Arc<ConnectionsServer>>,
    ConnAuth(auth): ConnAuth,
) -> Result<Response, ApiError> {
    Ok(no_store_success(server.directory.renew_lease(&auth).await?))
}

async fn heartbeat_handler(
    State(server): State<Arc<ConnectionsServer>>,
    ConnAuth(auth): ConnAuth,
    Json(req): Json<ConnectionHeartbeatRequest>,
) -> Result<Response, ApiError> {
    let mut response =
        api_success(server.directory.heartbeat(&auth, req.health).await?).into_response();
    if let Some(hint) = server.route_control().and_then(|c| {
        c.tunnel_lifecycle()
            .and_then(|m| m.take_hint(&auth.node_id))
    }) {
        response
            .headers_mut()
            .insert("x-talos-route-state-revision", hint.into());
    }
    Ok(response)
}

async fn unregister_handler(
    State(server): State<Arc<ConnectionsServer>>,
    ConnAuth(auth): ConnAuth,
) -> Result<Response, ApiError> {
    Ok(api_success(server.directory.unregister(&auth).await?).into_response())
}

async fn list_computers_handler(
    State(server): State<Arc<ConnectionsServer>>,
    AuthActor(actor): AuthActor,
    Query(req): Query<ComputerListRequest>,
) -> Result<Response, ApiError> {
    Ok(api_success(server.directory.list_computers(&actor, req).await?).into_response())
}

async fn create_computer_handler(
    State(server): State<Arc<ConnectionsServer>>,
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
    State(server): State<Arc<ConnectionsServer>>,
    AuthActor(actor): AuthActor,
    Path(node_id): Path<String>,
) -> Result<Response, ApiError> {
    Ok(api_success(server.directory.get_computer(&actor, &node_id).await?).into_response())
}

async fn rename_computer_handler(
    State(server): State<Arc<ConnectionsServer>>,
    AuthActor(actor): AuthActor,
    Path(node_id): Path<String>,
    Json(mut req): Json<RenameComputerRequest>,
) -> Result<Response, ApiError> {
    req.node_id = node_id;
    Ok(api_success(server.directory.rename_computer(&actor, req).await?).into_response())
}

async fn set_computer_status_handler(
    State(server): State<Arc<ConnectionsServer>>,
    AuthActor(actor): AuthActor,
    Path(node_id): Path<String>,
    Json(mut req): Json<SetComputerStatusRequest>,
) -> Result<Response, ApiError> {
    req.node_id = node_id;
    Ok(api_success(server.directory.set_computer_status(&actor, req).await?).into_response())
}

async fn delete_computer_handler(
    State(server): State<Arc<ConnectionsServer>>,
    AuthActor(actor): AuthActor,
    Path(node_id): Path<String>,
) -> Result<Response, ApiError> {
    let deleted = server.directory.delete_computer(&actor, &node_id).await?;
    if server.config.public_forwarder.is_some() {
        if let Some(control) = server.route_control() {
            let _lifecycle = server.directory.lock_lifecycle(&node_id).await;
            control.unlink_computer(&actor.user_id, &node_id).await?;
        }
    }
    Ok(api_success(deleted).into_response())
}

async fn rotate_credential_handler(
    State(server): State<Arc<ConnectionsServer>>,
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
