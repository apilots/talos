//! Private LAN Direct and Tunnel listeners share typed Gateway handlers.
//! Setup, legacy session reads, signed computer operations and one-use
//! browser continuations have separate admission rules.
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::{Body, BodyDataStream, Bytes};
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::header::{
    ACCESS_CONTROL_ALLOW_HEADERS, ACCESS_CONTROL_ALLOW_METHODS, ACCESS_CONTROL_ALLOW_ORIGIN,
    ACCESS_CONTROL_MAX_AGE, ACCESS_CONTROL_REQUEST_HEADERS, ACCESS_CONTROL_REQUEST_METHOD,
    CACHE_CONTROL, VARY, X_CONTENT_TYPE_OPTIONS,
};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::Stream;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{
    CreateRouteSessionRequest, CreateRouteSessionResponse, RouteSessionChallengeRequest,
    RouteSessionChallengeResponse, LOCAL_COMPUTER_ID, PATH_ROUTE_SESSIONS,
    PATH_ROUTE_SESSION_CHALLENGE,
};
use tokio_util::sync::{CancellationToken, WaitForCancellationFutureOwned};

use super::computer_routing::SelectedComputer;
use super::errors::{api_success, normalize_extractor_rejection, ApiError, JsonResponse};
use super::lifecycle::ServerLifecycle;
use super::remote_auth::{
    AuthorizedRemoteRequest, PrecheckedRemoteSession, RemoteIngressAuthority, RemoteRequestProof,
    RemoteRequestScope, RestrictedIngressConfig, ValidatedIngressConfig, HEADER_ROUTE_DEVICE_PROOF,
    HEADER_ROUTE_SESSION_TOKEN, MAX_CHALLENGE_NONCE_BYTES,
};
use super::remote_ingress_guards::{
    apply_response_headers, error_response, extract_remote_proof, match_restricted_route,
    restricted_method_not_allowed_handler, restricted_not_found_handler,
    strip_in_process_auth_extensions, validate_empty_body, validate_request_envelope,
    validate_setup_request, GuardResult, RestrictedRoute,
};
use super::remote_product::{self, ProductPolicy, OPERATION};
use super::state::HttpApiState;
use super::HttpServer;
use talos_app_protocol::relay::RelayCallbackOrigin;

pub(super) const DESKTOP_ACTIVE_VIEWER_SLOTS: usize = 16;
pub(super) const DESKTOP_PENDING_HANDSHAKE_SLOTS: usize = 8;
const DESKTOP_PENDING_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) struct RestrictedIngressState {
    policy: ProductPolicy,
    budget: Option<ConnectorBudget>,
    pub(super) desktop_slots: Arc<tokio::sync::Semaphore>,
    pub(super) desktop_pending_slots: Arc<tokio::sync::Semaphore>,
    desktop_handshake_timeout: Duration,
    pub(super) viewer_tickets: super::desktop::ViewerTickets,
    callbacks: talos_gateway::McpCallbackListener,
    config: Arc<ValidatedIngressConfig>,
    authority: Arc<dyn RemoteIngressAuthority>,
    lifecycle: Arc<ServerLifecycle>,
}

impl RestrictedIngressState {
    pub(super) fn is_quiescing_or_later(&self) -> bool {
        self.lifecycle.is_quiescing_or_later()
    }

    pub(super) async fn wait_for_shutdown(&self) {
        let mut rx = self.lifecycle.subscribe();
        if self.lifecycle.is_quiescing_or_later() || rx.borrow_and_update().is_quiescing_or_later()
        {
            return;
        }
        while rx.changed().await.is_ok() {
            if self.lifecycle.is_quiescing_or_later()
                || rx.borrow_and_update().is_quiescing_or_later()
            {
                return;
            }
        }
        if self.lifecycle.is_quiescing_or_later() {
            return;
        }
        std::future::pending::<()>().await;
    }

    pub(super) fn desktop_handshake_timeout(&self) -> Duration {
        self.desktop_handshake_timeout
    }

    pub(super) fn try_acquire_desktop_pending_slot(&self) -> Option<OwnedSemaphorePermit> {
        if self.lifecycle.is_quiescing_or_later() {
            return None;
        }
        self.desktop_pending_slots.clone().try_acquire_owned().ok()
    }

    pub(super) fn try_acquire_desktop_slot(&self) -> Option<OwnedSemaphorePermit> {
        if self.lifecycle.is_quiescing_or_later() {
            return None;
        }
        self.desktop_slots.clone().try_acquire_owned().ok()
    }

    pub(super) async fn precheck_session(
        &self,
        proof: &RemoteRequestProof,
        scope: &RemoteRequestScope,
    ) -> TalosResult<PrecheckedRemoteSession> {
        if self.lifecycle.is_quiescing_or_later() {
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Restricted ingress is shutting down.",
            ));
        }
        let prechecked = self.authority.precheck_session(proof, scope).await?;
        if prechecked.cancellation.is_cancelled() || self.lifecycle.is_quiescing_or_later() {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Route session is no longer active.",
            ));
        }
        if prechecked
            .max_body_read
            .is_some_and(|duration| duration.is_zero())
        {
            return Err(TalosError::new(
                ErrorCode::ResourceExpired,
                "Route session or device proof has expired.",
            ));
        }
        Ok(prechecked)
    }

    pub(super) async fn authorize(
        &self,
        binding: &str,
        proof: RemoteRequestProof,
        scope: RemoteRequestScope,
    ) -> TalosResult<AuthorizedRemoteRequest> {
        if self.lifecycle.is_quiescing_or_later() {
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Restricted ingress is shutting down.",
            ));
        }
        let authorized = self
            .authority
            .authorize(binding, proof, scope.clone())
            .await?;
        if authorized.principal.computer_id() != self.config.computer_id
            || authorized.principal.route_kind() != self.config.route_kind
            || !authorized.principal.matches_scope(&scope)
        {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Remote principal does not match target computer, route, session or operation.",
            ));
        }
        if authorized.cancellation.is_cancelled() || self.lifecycle.is_quiescing_or_later() {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Route session is no longer active.",
            ));
        }
        Ok(authorized)
    }
}

impl HttpServer {
    /// Build a private, additive restricted Gateway router for LAN Direct or
    /// Tunnel listeners mounted explicitly by `talos-base`.
    ///
    /// Leaves the regular public router (`HttpServer::router`) untouched.
    pub fn restricted_remote_router(
        &self,
        config: RestrictedIngressConfig,
        authority: Arc<dyn RemoteIngressAuthority>,
    ) -> TalosResult<Router> {
        let validated = Arc::new(config.validate()?);
        let api_state = Arc::new(HttpApiState::new(
            self.gateway.clone(),
            #[cfg(test)]
            self.service.clone(),
            #[cfg(test)]
            self.event_service.clone(),
            self.base_config.clone(),
            self.auth_service.clone(),
            // Never allow auth_disabled bypass on restricted remote ingress.
            false,
            self.lifecycle.clone(),
        ));
        let ingress_state = Arc::new(RestrictedIngressState {
            policy: ProductPolicy::new(self.gateway.max_upload_bytes())?,
            budget: (validated.route_kind == talos_types::RouteKind::Tunnel)
                .then(ConnectorBudget::new),
            desktop_slots: Arc::new(tokio::sync::Semaphore::new(DESKTOP_ACTIVE_VIEWER_SLOTS)),
            desktop_pending_slots: Arc::new(tokio::sync::Semaphore::new(
                DESKTOP_PENDING_HANDSHAKE_SLOTS,
            )),
            desktop_handshake_timeout: DESKTOP_PENDING_HANDSHAKE_TIMEOUT,
            viewer_tickets: Default::default(),
            callbacks: Default::default(),
            config: validated.clone(),
            authority,
            lifecycle: self.lifecycle.clone(),
        });

        let session_setup_routes = Router::new()
            .route(
                PATH_ROUTE_SESSION_CHALLENGE,
                post(challenge_handler)
                    .layer(DefaultBodyLimit::max(validated.max_challenge_body_bytes)),
            )
            .route(
                PATH_ROUTE_SESSIONS,
                post(create_session_handler).layer(DefaultBodyLimit::max(
                    validated.max_create_session_body_bytes,
                )),
            )
            .with_state(ingress_state.clone());

        // Do not merge custom Host routes, public auth, or routing middleware.
        let products = Self::computer_routes()
            .route(
                "/v1/sessions/:session_id/message-queue",
                get(super::message_queue::list_session_queue_handler),
            )
            .route(
                "/v1/file-previews/resources/:preview_id/*resource",
                get(super::file_preview::remote_resource),
            )
            .with_state(api_state);

        Ok(Router::new()
            .merge(session_setup_routes)
            .merge(products)
            .fallback(restricted_not_found_handler)
            .method_not_allowed_fallback(restricted_method_not_allowed_handler)
            .layer(middleware::from_fn(normalize_extractor_rejection))
            .layer(middleware::from_fn_with_state(
                ingress_state,
                restricted_ingress_middleware,
            )))
    }
}

async fn challenge_handler(
    State(state): State<Arc<RestrictedIngressState>>,
    Json(request): Json<RouteSessionChallengeRequest>,
) -> Result<JsonResponse<RouteSessionChallengeResponse>, ApiError> {
    if request.client_nonce.trim().is_empty()
        || request.client_nonce.len() > MAX_CHALLENGE_NONCE_BYTES
        || request.host_incarnation.trim().is_empty()
        || request.route_id.trim().is_empty()
        || request.binding_revision == 0
    {
        return Err(ApiError::from_talos_error(TalosError::new(
            ErrorCode::InvalidRequest,
            "Challenge request contains missing or invalid fields.",
        )));
    }
    if request.computer_id != state.config.computer_id
        || request.intended_origin != state.config.expected_origin
    {
        return Err(ApiError::from_talos_error(TalosError::new(
            ErrorCode::PermissionDenied,
            "Challenge target computer or origin does not match this restricted ingress.",
        )));
    }

    let expected_nonce = request.client_nonce.clone();
    let response = state
        .authority
        .challenge(request)
        .await
        .map_err(ApiError::from_talos_error)?;

    if response.computer_id != state.config.computer_id || response.client_nonce != expected_nonce {
        return Err(ApiError::from_talos_error(TalosError::new(
            ErrorCode::PermissionDenied,
            "Host challenge response binding mismatch.",
        )));
    }
    Ok(api_success(response))
}

async fn create_session_handler(
    State(state): State<Arc<RestrictedIngressState>>,
    Json(request): Json<CreateRouteSessionRequest>,
) -> Result<JsonResponse<CreateRouteSessionResponse>, ApiError> {
    if request.challenge_id.trim().is_empty()
        || request.grant_token.trim().is_empty()
        || request.device_key_id.trim().is_empty()
        || request.device_proof.trim().is_empty()
    {
        return Err(ApiError::from_talos_error(TalosError::new(
            ErrorCode::InvalidRequest,
            "Route session request requires challengeId, grantToken, deviceKeyId and deviceProof.",
        )));
    }

    let response = state
        .authority
        .create_session(request)
        .await
        .map_err(ApiError::from_talos_error)?;

    if response.route_kind != state.config.route_kind || response.allowed_operations.is_empty() {
        return Err(ApiError::from_talos_error(TalosError::new(
            ErrorCode::PermissionDenied,
            "Route session response conflicts with restricted ingress policy.",
        )));
    }
    Ok(api_success(response))
}

async fn restricted_ingress_middleware(
    State(state): State<Arc<RestrictedIngressState>>,
    mut req: Request,
    next: Next,
) -> Response {
    strip_in_process_auth_extensions(&mut req);

    if state.lifecycle.is_quiescing_or_later() {
        return apply_response_headers(
            ApiError::new(ErrorCode::ServiceUnavailable).into_response(),
            None,
        );
    }

    // cloudflared sets these on the final loopback hop. The original peer
    // and scheme are never identity inputs on this listener.
    if state.config.route_kind == talos_types::RouteKind::Tunnel {
        for name in [
            "x-forwarded-for",
            "x-forwarded-proto",
            "cf-connecting-ip",
            "cf-visitor",
            "cf-ipcountry",
            "cf-ray",
            "cdn-loop",
        ] {
            req.headers_mut().remove(name);
        }
    }
    let allowed_origin = match validate_request_envelope(&req, &state.config) {
        Ok(origin) => origin,
        Err(response) => return apply_response_headers(*response, None),
    };

    if req.method() == Method::OPTIONS {
        return match handle_cors_preflight(&state.policy, &req, allowed_origin.as_deref()) {
            Ok(response) => response,
            Err(response) => apply_response_headers(*response, None),
        };
    }

    let computer = req.headers().contains_key(OPERATION);
    if !computer
        && req.method() == Method::GET
        && matches!(
            req.uri().path(),
            "/v1/desktop/stream" | "/v1/mcp/oauth/callback"
        )
    {
        if req.headers().contains_key(HEADER_ROUTE_SESSION_TOKEN)
            || req.headers().contains_key(HEADER_ROUTE_DEVICE_PROOF)
            || validate_empty_body(req.headers()).is_err()
        {
            return apply_response_headers(cancelled_response(), allowed_origin.as_deref());
        }
        if req.uri().path() == "/v1/desktop/stream" {
            req.extensions_mut().insert(state);
            return apply_response_headers(next.run(req).await, allowed_origin.as_deref());
        }
        req.extensions_mut().insert(state.callbacks.clone());
        return apply_response_headers(next.run(req).await, allowed_origin.as_deref());
    }
    let route = if computer {
        state
            .policy
            .validate(&req, req.method())
            .map(|_| RestrictedRoute::Product(remote_product::scope()))
    } else {
        match_restricted_route(req.method(), req.uri().path())
    };
    let route = match route {
        Ok(route) => route,
        Err(response) => return apply_response_headers(*response, allowed_origin.as_deref()),
    };

    match route {
        RestrictedRoute::Challenge => {
            if let Err(response) =
                validate_setup_request(req.headers(), state.config.max_challenge_body_bytes)
            {
                return apply_response_headers(*response, allowed_origin.as_deref());
            }
            apply_response_headers(next.run(req).await, allowed_origin.as_deref())
        }
        RestrictedRoute::CreateSession => {
            if let Err(response) =
                validate_setup_request(req.headers(), state.config.max_create_session_body_bytes)
            {
                return apply_response_headers(*response, allowed_origin.as_deref());
            }
            apply_response_headers(next.run(req).await, allowed_origin.as_deref())
        }
        RestrictedRoute::Product(scope) => {
            if !computer {
                if let Err(response) = validate_empty_body(req.headers()) {
                    return apply_response_headers(*response, allowed_origin.as_deref());
                }
            }
            let proof = match extract_remote_proof(req.headers()) {
                Ok(proof) => proof,
                Err(response) => {
                    return apply_response_headers(*response, allowed_origin.as_deref());
                }
            };
            let (request_target, _slot) = if computer {
                let prechecked = match state.precheck_session(&proof, &scope).await {
                    Ok(prechecked) => prechecked,
                    Err(error) => {
                        return apply_response_headers(
                            ApiError::from_talos_error(error).into_response(),
                            allowed_origin.as_deref(),
                        );
                    }
                };
                match state
                    .policy
                    .bind(&mut req, &prechecked, &state.lifecycle)
                    .await
                {
                    Ok(binding) => binding,
                    Err(response) => {
                        return apply_response_headers(*response, allowed_origin.as_deref())
                    }
                }
            } else {
                (
                    req.uri()
                        .path_and_query()
                        .map_or(req.uri().path(), |v| v.as_str())
                        .to_owned(),
                    None,
                )
            };
            let authorized = match state.authorize(&request_target, proof, scope).await {
                Ok(authorized) => authorized,
                Err(error) => {
                    return apply_response_headers(
                        ApiError::from_talos_error(error).into_response(),
                        allowed_origin.as_deref(),
                    );
                }
            };

            // Only use verified identity. Never infer fairness keys from network headers.
            let permits = if let Some(budget) = &state.budget {
                let Some(permits) = budget.admit(authorized.principal.device_key_id()) else {
                    return apply_response_headers(
                        *error_response(
                            ErrorCode::ServiceUnavailable,
                            "Remote request capacity exhausted.",
                        ),
                        allowed_origin.as_deref(),
                    );
                };
                Some(permits)
            } else {
                None
            };

            req.headers_mut().remove(HEADER_ROUTE_SESSION_TOKEN);
            req.headers_mut().remove(HEADER_ROUTE_DEVICE_PROOF);
            req.extensions_mut()
                .insert(authorized.principal.to_request_identity());
            req.extensions_mut().insert(SelectedComputer {
                computer_id: LOCAL_COMPUTER_ID.into(),
                requested_alias: Some(authorized.principal.computer_id().to_string()),
            });

            if computer {
                let Some(access_scope) = authorized.principal.access_scope else {
                    return apply_response_headers(cancelled_response(), allowed_origin.as_deref());
                };
                req.extensions_mut()
                    .insert(talos_app_protocol::relay::AccessScope(access_scope));
                req.extensions_mut().insert(super::auth::RelayDelegatedAuth);
                req.extensions_mut().insert(
                    state
                        .viewer_tickets
                        .issuer(access_scope, authorized.cancellation.clone()),
                );
                req.extensions_mut()
                    .insert(talos_gateway::McpCallbackBinding {
                        listener: state.callbacks.clone(),
                        cancellation: authorized.cancellation.clone(),
                    });
                req.extensions_mut()
                    .insert(RelayCallbackOrigin(state.config.expected_origin.clone()));
            }
            let cancellation = authorized.cancellation;
            let response = tokio::select! {
                biased;
                () = cancellation.cancelled() => {
                    return apply_response_headers(
                        cancelled_response(),
                        allowed_origin.as_deref(),
                    );
                }
                response = next.run(req) => response,
            };

            let (parts, body) = response.into_parts();
            let response =
                Response::from_parts(parts, wrap_cancellable_body(body, cancellation, permits));
            apply_response_headers(response, allowed_origin.as_deref())
        }
    }
}

pub(super) fn cancelled_response() -> Response {
    ApiError::from_talos_error(TalosError::new(
        ErrorCode::Unauthenticated,
        "Route session authorization was cancelled or expired.",
    ))
    .into_response()
}

fn handle_cors_preflight(
    policy: &ProductPolicy,
    req: &Request,
    allowed_origin: Option<&str>,
) -> GuardResult<Response> {
    let origin = allowed_origin.ok_or_else(|| {
        error_response(
            ErrorCode::PermissionDenied,
            "CORS preflight requires an approved Origin header.",
        )
    })?;
    let headers = req.headers();
    if headers.contains_key(HEADER_ROUTE_SESSION_TOKEN)
        || headers.contains_key(HEADER_ROUTE_DEVICE_PROOF)
    {
        return Err(error_response(
            ErrorCode::PermissionDenied,
            "Route session credentials are not permitted on CORS preflight requests.",
        ));
    }
    validate_empty_body(headers)?;

    let mut req_methods = headers.get_all(ACCESS_CONTROL_REQUEST_METHOD).iter();
    let Some(first_method) = req_methods.next() else {
        return Err(error_response(
            ErrorCode::PermissionDenied,
            "CORS preflight requires Access-Control-Request-Method.",
        ));
    };
    if req_methods.next().is_some() {
        return Err(error_response(
            ErrorCode::PermissionDenied,
            "Duplicate Access-Control-Request-Method headers are not permitted.",
        ));
    }
    let requested_method = Method::from_bytes(first_method.as_bytes()).map_err(|_| {
        error_response(
            ErrorCode::InvalidRequest,
            "Invalid Access-Control-Request-Method header.",
        )
    })?;

    let computer = headers
        .get_all(ACCESS_CONTROL_REQUEST_HEADERS)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|s| s.split(','))
        .any(|name| name.trim().eq_ignore_ascii_case(OPERATION));
    let route = if computer {
        policy.validate(req, &requested_method)?;
        RestrictedRoute::Product(remote_product::scope())
    } else {
        match_restricted_route(&requested_method, req.uri().path())?
    };
    let (allow_method, allow_headers_slice, allow_headers_value) = match route {
        RestrictedRoute::Challenge | RestrictedRoute::CreateSession => {
            ("POST", &["content-type"][..], "content-type".to_string())
        }
        RestrictedRoute::Product(_) if computer => (
            requested_method.as_str(),
            &[HEADER_ROUTE_SESSION_TOKEN, HEADER_ROUTE_DEVICE_PROOF, OPERATION, "content-type", "range"][..],
            format!("{HEADER_ROUTE_SESSION_TOKEN}, {HEADER_ROUTE_DEVICE_PROOF}, {OPERATION}, content-type, range"),
        ),
        RestrictedRoute::Product(_) => (
            "GET",
            &[HEADER_ROUTE_SESSION_TOKEN, HEADER_ROUTE_DEVICE_PROOF][..],
            format!("{HEADER_ROUTE_SESSION_TOKEN}, {HEADER_ROUTE_DEVICE_PROOF}"),
        ),
    };
    validate_requested_cors_headers(headers, allow_headers_slice)?;

    let mut response = Response::builder()
        .status(StatusCode::NO_CONTENT)
        .header(CACHE_CONTROL, "no-store")
        .header(X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(ACCESS_CONTROL_ALLOW_METHODS, allow_method)
        .header(ACCESS_CONTROL_ALLOW_HEADERS, allow_headers_value)
        .header(ACCESS_CONTROL_MAX_AGE, "60")
        .header(
            VARY,
            "Origin, Access-Control-Request-Method, Access-Control-Request-Headers",
        )
        .body(Body::empty())
        .map_err(|_| {
            error_response(
                ErrorCode::InternalError,
                "Failed to build CORS preflight response.",
            )
        })?;
    if let Ok(origin_value) = HeaderValue::from_str(origin) {
        response
            .headers_mut()
            .insert(ACCESS_CONTROL_ALLOW_ORIGIN, origin_value);
    }
    Ok(response)
}

fn validate_requested_cors_headers(headers: &HeaderMap, allowed: &[&str]) -> GuardResult<()> {
    for raw in headers.get_all(ACCESS_CONTROL_REQUEST_HEADERS) {
        let text = raw.to_str().map_err(|_| {
            error_response(
                ErrorCode::PermissionDenied,
                "Access-Control-Request-Headers must be valid ASCII.",
            )
        })?;
        if text.trim().is_empty() {
            return Err(error_response(
                ErrorCode::PermissionDenied,
                "Access-Control-Request-Headers must not be empty.",
            ));
        }
        for token in text.split(',') {
            let name = token.trim().to_ascii_lowercase();
            if name.is_empty() || !allowed.contains(&name.as_str()) {
                return Err(error_response(
                    ErrorCode::PermissionDenied,
                    "Requested CORS header is not allowed on restricted remote ingress.",
                ));
            }
        }
    }
    Ok(())
}

use tokio::sync::{OwnedSemaphorePermit, Semaphore};
type RequestPermits = (OwnedSemaphorePermit, OwnedSemaphorePermit);

/// Keep capacity for listener setup and probes. The body owns both permits,
/// including for long-lived streams. An idle device holds no semaphore.
struct ConnectorBudget {
    requests: Arc<Semaphore>,
    devices: std::sync::Mutex<std::collections::HashMap<String, std::sync::Weak<Semaphore>>>,
}

impl ConnectorBudget {
    fn new() -> Self {
        Self {
            requests: Arc::new(Semaphore::new(56)),
            devices: Default::default(),
        }
    }

    fn admit(&self, device: &str) -> Option<RequestPermits> {
        let total = self.requests.clone().try_acquire_owned().ok()?;
        let mut devices = self.devices.lock().expect("device budgets lock");
        let slots = match devices.get(device).and_then(std::sync::Weak::upgrade) {
            Some(slots) => slots,
            None => {
                if devices.len() >= 64 {
                    devices.retain(|_, entry| entry.strong_count() > 0);
                }
                let slots = Arc::new(Semaphore::new(32));
                devices.insert(device.to_owned(), Arc::downgrade(&slots));
                slots
            }
        };
        Some((total, slots.try_acquire_owned().ok()?))
    }
}

struct CancellableBodyStream {
    _permits: Option<RequestPermits>,
    inner: Option<Pin<Box<BodyDataStream>>>,
    cancelled: Pin<Box<WaitForCancellationFutureOwned>>,
}

impl Stream for CancellableBodyStream {
    type Item = Result<Bytes, io::Error>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        if this.inner.is_none() {
            return Poll::Ready(None);
        }
        if this.cancelled.as_mut().poll(cx).is_ready() {
            this.inner = None;
            return Poll::Ready(Some(Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "route session cancelled",
            ))));
        }
        let inner = this.inner.as_mut().expect("checked inner is Some");
        match inner.as_mut().poll_next(cx) {
            Poll::Ready(Some(Ok(chunk))) => Poll::Ready(Some(Ok(chunk))),
            Poll::Ready(Some(Err(error))) => {
                this.inner = None;
                Poll::Ready(Some(Err(io::Error::other(error))))
            }
            Poll::Ready(None) => {
                this.inner = None;
                Poll::Ready(None)
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

fn wrap_cancellable_body(
    body: Body,
    cancellation: CancellationToken,
    permits: Option<RequestPermits>,
) -> Body {
    if cancellation.is_cancelled() {
        drop(body);
        return Body::from_stream(futures_util::stream::once(async {
            Err::<Bytes, io::Error>(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "route session cancelled",
            ))
        }));
    }
    Body::from_stream(CancellableBodyStream {
        _permits: permits,
        inner: Some(Box::pin(body.into_data_stream())),
        cancelled: Box::pin(cancellation.cancelled_owned()),
    })
}
