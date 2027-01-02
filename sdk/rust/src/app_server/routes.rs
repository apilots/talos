//! Adapt typed Gateway HTTP requests after serialization. Control requests stay
//! on the fixed account origin and never enter the product selector.
pub(super) mod devices;

use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use reqwest::{header, Method, Request, Response, Url};
use serde_json::Value;
use talos_app_protocol::requests::ClientRequestParams;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::computer_routes::{RouteFailureKind, RouteKind};

use super::{AppServerClient, ComputerHttpTransport, HttpAuthMode, APP_SERVER_REQUEST_TIMEOUT};
use crate::computer_routes::{
    validate_control_origin, ComputerConnectionManager, ComputerRouteConfig, EnrolledDevice,
    ProductPayload, ProductScope, RemoteHttpRequest, ReqwestRouteTransport, RouteError,
    SelectedRoute, HEADER_ROUTE_DEVICE_PROOF, HEADER_ROUTE_SESSION_TOKEN,
};

pub(super) struct RoutedComputer {
    manager: ComputerConnectionManager,
    transport: Arc<ReqwestRouteTransport>,
    pending: Mutex<HashMap<String, PendingDesktop>>,
    network_watcher_started: AtomicBool,
}

// Scoped to a single enrolled client and its HTTP clones. Never expose an
// alternate session or the Native token in the public grant.
#[derive(Clone)]
pub(super) struct DesktopIssuer {
    route: SelectedRoute,
    network: u64,
}

struct PendingDesktop {
    issuer: DesktopIssuer,
    digest: [u8; 32],
    generation: String,
    expires_at: i64,
}

impl AppServerClient {
    /// Explicitly pinned devices require route support. Automatic devices
    /// can also negotiate older Native deployments over HTTPS.
    pub fn connect_computer_routes(
        mut config: ComputerRouteConfig,
        device: Arc<EnrolledDevice>,
        transport: Arc<ReqwestRouteTransport>,
    ) -> TalosResult<Self> {
        device
            .verify_scope(&config.computer_id, &config.device_key_id)
            .map_err(|_| TalosError::authorization_denied())?;
        config.negotiation_policy.allow_legacy_native &= device.is_automatic();
        config.negotiation_policy.allow_standalone = false;
        let origin = validate_control_origin(&config.control_origin)?;
        let token = config.access_token.clone();
        let computer = config.computer_id.clone();
        let mut manager =
            ComputerConnectionManager::new(config, transport.clone(), device.clone())?;
        if device.is_automatic() {
            if origin.scheme() != "https" {
                return Err(TalosError::authorization_denied());
            }
            manager.control.automatic_device = Some(device);
        }
        let control_client = transport.control_client();
        let routes = Arc::new(RoutedComputer {
            manager,
            transport,
            pending: Default::default(),
            network_watcher_started: AtomicBool::new(false),
        });
        routes.ensure_network_watcher();
        Ok(Self::from_http(ComputerHttpTransport {
            client: control_client,
            routes: Some(routes),
            origin,
            access_token: token,
            computer_id: Some(computer),
            auth_mode: HttpAuthMode::ExplicitUser,
            tasks: Default::default(),
        }))
    }

    /// Dispatch a decoded product operation without accepting caller-provided
    /// transport credentials, URLs or arbitrary headers.
    pub async fn send_computer_request(&self, params: ClientRequestParams) -> TalosResult<Value> {
        let http = self.remote_http()?;
        http.require_user_auth()?;
        if http.computer_id.is_none()
            || params.method().as_str().starts_with("auth/")
            || http.central_request(&params)?.is_some()
        {
            return Err(TalosError::authorization_denied());
        }
        let result = http.send_params(params).await;
        // Older Servers may need to cache the signed-in identity. Restore
        // that cache for a subsequent call without ever replaying a mutation.
        if let Some(routes) = &http.routes {
            if routes.legacy_native()
                && result
                    .as_ref()
                    .is_err_and(|e| e.is_code(ErrorCode::Unauthenticated))
            {
                let token = routes
                    .manager
                    .ensure_active(routes.manager.lifecycle_generation())?;
                match super::product::bootstrap_account(
                    &http.client,
                    &http.origin,
                    &token,
                    APP_SERVER_REQUEST_TIMEOUT,
                )
                .await
                {
                    Ok(identity) if identity.user.user_id != routes.manager.scope().account_id => {
                        return Err(TalosError::authorization_denied());
                    }
                    Ok(_) => {}
                    Err(error) => talos_logging::report_error(&error),
                }
            }
        }
        result
    }

    /// Cancel this selection's route manager and timeline readers even while a
    /// caller holds the client lock. The owner must also retire legacy handles.
    pub fn computer_session_invalidator(&self) -> impl Fn() + Send + Sync + 'static {
        let state = self
            .computer_http
            .as_ref()
            .map(|http| (http.routes.clone(), http.tasks.clone()));
        move || {
            if let Some((routes, tasks)) = &state {
                if let Some(routes) = routes {
                    routes.logout();
                }
                tasks.abort();
            }
        }
    }

    /// Drop cached LAN routes and fence active Direct streams even while a
    /// caller holds the client lock.
    pub fn computer_network_invalidator(&self) -> impl Fn() + Send + Sync + 'static {
        let routes = self
            .computer_http
            .as_ref()
            .and_then(|http| http.routes.clone());
        move || {
            if let Some(routes) = &routes {
                routes.invalidate_network();
            }
        }
    }

    /// Drop cached LAN routes after an interface change.
    pub fn on_computer_network_change(&self) {
        if let Some(routes) = self
            .computer_http
            .as_ref()
            .and_then(|http| http.routes.as_ref())
        {
            routes.invalidate_network();
        }
    }
}

impl ComputerHttpTransport {
    pub(super) fn invalidate_routes(&self) {
        if let Some(routes) = &self.routes {
            routes.logout();
        }
    }
}

fn target(url: &Url) -> String {
    match url.query() {
        Some(query) => format!("{}?{query}", url.path()),
        None => url.path().to_owned(),
    }
}

fn text_header(request: &Request, name: header::HeaderName) -> TalosResult<Option<&str>> {
    request
        .headers()
        .get(name)
        .map(|v| v.to_str())
        .transpose()
        .map_err(|_| TalosError::new(ErrorCode::InvalidRequest, "Invalid product header."))
}

/// A response stream may outlive its original client handle. Keep the manager
/// alive and interrupt pending reads on logout or a Direct network change.
#[derive(Default, Clone)]
pub(super) struct StreamFence {
    lifecycle: Option<tokio::sync::watch::Receiver<u64>>,
    network: Option<tokio::sync::watch::Receiver<u64>>,
    _owner: Option<Arc<RoutedComputer>>,
    public_media: bool,
}

impl StreamFence {
    pub(super) fn admitted(&mut self) {
        if self.public_media {
            self.network = None;
        }
    }

    async fn changed(receiver: &mut Option<tokio::sync::watch::Receiver<u64>>) {
        if let Some(receiver) = receiver {
            let _ = receiver.clone().changed().await;
        } else {
            std::future::pending().await
        }
    }

    pub(super) async fn guard<T>(
        &mut self,
        operation: impl std::future::Future<Output = T>,
    ) -> TalosResult<T> {
        tokio::select! {
            biased;
            _ = Self::changed(&mut self.lifecycle) => Err(TalosError::authorization_denied()),
            _ = Self::changed(&mut self.network) => Err(TalosError::new(ErrorCode::ServiceUnavailable, "Computer network changed.")),
            result = operation => Ok(result),
        }
    }
}

impl RoutedComputer {
    pub(super) fn stream_fence(self: &Arc<Self>) -> StreamFence {
        StreamFence {
            lifecycle: Some(self.manager.subscribe_lifecycle()),
            network: Some(self.manager.subscribe_network()),
            _owner: Some(self.clone()),
            public_media: false,
        }
    }

    fn logout(&self) {
        self.manager.on_logout();
        self.pending.lock().expect("desktop grants").clear();
    }

    fn invalidate_network(&self) {
        self.manager.on_network_change();
        self.transport.on_network_change();
        self.pending.lock().expect("desktop grants").clear();
    }

    fn sync_network(&self) {
        if self.manager.refresh_network_state() {
            self.transport.on_network_change();
            self.pending.lock().expect("desktop grants").clear();
        }
    }

    fn ensure_network_watcher(self: &Arc<Self>) {
        if !self.manager.has_network_watcher() {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        if self
            .network_watcher_started
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let weak = Arc::downgrade(self);
        let mut lifecycle = self.manager.subscribe_lifecycle();
        let mut external_watch = self.manager.clone_external_network_watch();
        let poll_interval = self.manager.network_poll_interval();
        handle.spawn(async move {
            let mut interval = poll_interval.map(|period| {
                let mut ticker = tokio::time::interval(period);
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                ticker
            });
            if let Some(ticker) = interval.as_mut() {
                ticker.tick().await;
            }
            loop {
                tokio::select! {
                    biased;
                    _ = lifecycle.changed() => break,
                    changed = async {
                        match external_watch.as_mut() {
                            Some(rx) => rx.changed().await,
                            None => std::future::pending().await,
                        }
                    } => {
                        let Some(routes) = weak.upgrade() else { break };
                        routes.sync_network();
                        if changed.is_err() {
                            external_watch = None;
                            if interval.is_none() {
                                break;
                            }
                        }
                    }
                    _ = async {
                        match interval.as_mut() {
                            Some(ticker) => {
                                ticker.tick().await;
                            }
                            None => std::future::pending().await,
                        }
                    } => {
                        let Some(routes) = weak.upgrade() else { break };
                        routes.sync_network();
                        if !routes.manager.has_snapshot_probe() {
                            interval = None;
                            if external_watch.is_none() {
                                break;
                            }
                        }
                    }
                }
            }
        });
    }

    pub(super) async fn send(
        self: &Arc<Self>,
        original: Request,
        scope: ProductScope<'_>,
    ) -> TalosResult<Response> {
        self.ensure_network_watcher();
        self.sync_network();
        let fence = self.stream_fence();
        let network = self.manager.network_generation();
        let desktop = original.url().path() == "/v1/desktop/open";
        let events = text_header(&original, header::ACCEPT)? == Some("text/event-stream");
        let bytes = original
            .body()
            .map(|body| {
                body.as_bytes().ok_or_else(|| {
                    TalosError::new(
                        ErrorCode::InvalidRequest,
                        "Expected serialized product bytes.",
                    )
                })
            })
            .transpose()?;
        let timeout = original.timeout().copied();
        let file_transfer = original.headers().contains_key("x-talos-file-transfer");
        let idempotency = text_header(
            &original,
            header::HeaderName::from_static("idempotency-key"),
        )?;
        let response = self
            .manager
            .send_product_with(
                &target(original.url()),
                ProductPayload {
                    method: original.method().clone(),
                    body: bytes,
                    content_type: text_header(&original, header::CONTENT_TYPE)?,
                    range: text_header(&original, header::RANGE)?,
                },
                scope,
                |mut request, generation, kind, route| {
                    let mut fence = fence.clone();
                    let route = route.clone();
                    let issuer = desktop.then(|| DesktopIssuer {
                        route: route.clone(),
                        network,
                    });
                    async move {
                        // Never inherit the source credentials or headers on fallback.
                        if events {
                            request
                                .headers
                                .insert("accept".into(), "text/event-stream".into());
                        }
                        if kind == RouteKind::Native {
                            if file_transfer {
                                request
                                    .headers
                                    .insert("x-talos-file-transfer".into(), "true".into());
                            }
                            if let Some(value) = idempotency {
                                request
                                    .headers
                                    .insert("idempotency-key".into(), value.into());
                            }
                        }
                        if !desktop && kind != RouteKind::Direct {
                            fence.network = None;
                        }
                        let mut response = self
                            .dispatch(&route, request, generation, timeout, None, &mut fence)
                            .await?;
                        if events {
                            response.extensions_mut().insert(fence);
                        }
                        if let Some(issuer) = issuer {
                            response.extensions_mut().insert(issuer);
                        }
                        Ok(response)
                    }
                },
            )
            .await?;
        Ok(response)
    }

    fn legacy_native(&self) -> bool {
        matches!(
            self.manager.negotiated_mode(),
            Some(talos_types::NegotiatedRouteMode::LegacyNative)
        )
    }

    async fn dispatch(
        &self,
        route: &SelectedRoute,
        request: RemoteHttpRequest,
        generation: u64,
        timeout: Option<std::time::Duration>,
        upgrade: Option<&str>,
        fence: &mut StreamFence,
    ) -> Result<Response, RouteError> {
        self.manager.ensure_active(generation)?;
        if !request.headers.contains_key(HEADER_ROUTE_DEVICE_PROOF) && !self.legacy_native() {
            return Err(RouteError::new(
                RouteFailureKind::AccessDenied,
                "Missing device proof.",
            ));
        }
        let budget = timeout.unwrap_or(request.timeout);
        let response = fence
            .guard(tokio::time::timeout(
                budget,
                self.transport.send_prepared(request, timeout, upgrade),
            ))
            .await
            .map_err(|error| {
                RouteError::new(RouteFailureKind::AccessRevoked, error.to_string())
                    .with_api_code(error.error_code())
            })?
            .map_err(|_| {
                RouteError::new(
                    RouteFailureKind::AmbiguousPlatformError,
                    "Computer request timed out.",
                )
                .with_api_code(ErrorCode::Timeout)
            })??;
        if self
            .manager
            .observe_alternate_reqwest_response(route, &response)
        {
            if let SelectedRoute::Alternate(session) = route {
                self.pending
                    .lock()
                    .expect("desktop grants")
                    .retain(|_, item| {
                        !matches!(
                            &item.issuer.route,
                            SelectedRoute::Alternate(pending)
                                if pending.route_session_id == session.route_session_id
                                    && pending.session_token == session.session_token
                        )
                    });
            }
        }
        Ok(response)
    }

    pub(super) fn retain_desktop(
        &self,
        issuer: DesktopIssuer,
        open: &talos_types::DesktopOpenRequest,
        grant: talos_types::DesktopViewGrant,
    ) -> TalosResult<()> {
        let now = self.manager.now_secs();
        let mut pending = self.pending.lock().expect("desktop grants");
        pending.retain(|_, item| item.expires_at > now);
        self.manager
            .ensure_active(self.manager.lifecycle_generation())?;
        if issuer.network != self.manager.network_generation()
            || grant.generation != open.generation
            || grant.viewer_id != open.viewer_id
            || grant.ticket.is_empty()
            || grant.ticket.len() > 8192
            || grant.stream_id.is_empty()
            || grant.expires_at <= now
            || pending.len() >= 128
            || pending.contains_key(&grant.stream_id)
        {
            return Err(TalosError::authorization_denied());
        }
        pending.insert(
            grant.stream_id,
            PendingDesktop {
                issuer,
                digest: Sha256::digest(grant.ticket.as_bytes()).into(),
                generation: grant.generation,
                expires_at: grant.expires_at.min(now + 60),
            },
        );
        Ok(())
    }

    pub(super) async fn upgrade(
        self: &Arc<Self>,
        url: &Url,
        key: &str,
        ticket: &str,
        stream_id: &str,
        generation: Option<&str>,
    ) -> TalosResult<(Response, String, StreamFence)> {
        self.ensure_network_watcher();
        self.sync_network();
        let fence = self.stream_fence();
        let issuer = {
            let mut pending = self.pending.lock().expect("desktop grants");
            let grant = pending
                .get(stream_id)
                .ok_or_else(TalosError::authorization_denied)?;
            let digest: [u8; 32] = Sha256::digest(ticket.as_bytes()).into();
            if grant.digest != digest
                || grant.expires_at <= self.manager.now_secs()
                || grant.issuer.network != self.manager.network_generation()
                || generation.is_some_and(|value| value != grant.generation)
            {
                return Err(TalosError::authorization_denied());
            }
            pending.remove(stream_id).expect("pending grant").issuer
        };
        let result = self
            .manager
            .send_product_with(
                &target(url),
                ProductPayload {
                    method: Method::GET,
                    body: Some(ticket.as_bytes()),
                    content_type: None,
                    range: None,
                },
                ProductScope::Desktop(&issuer.route),
                |request, generation, kind, route| {
                    let mut fence = fence.clone();
                    let route = route.clone();
                    async move {
                        let admission =
                            self.desktop_admission(&request, generation, kind, ticket)?;
                        fence.public_media = kind != RouteKind::Direct;
                        let response = self
                            .dispatch(
                                &route,
                                request,
                                generation,
                                Some(APP_SERVER_REQUEST_TIMEOUT),
                                Some(key),
                                &mut fence,
                            )
                            .await?;
                        Ok((response, admission, fence))
                    }
                },
            )
            .await?;
        Ok(result)
    }

    fn desktop_admission(
        &self,
        request: &RemoteHttpRequest,
        generation: u64,
        kind: RouteKind,
        ticket: &str,
    ) -> Result<String, RouteError> {
        let denied = || {
            RouteError::new(
                RouteFailureKind::AccessDenied,
                "Missing desktop credentials.",
            )
        };
        let proof = request.headers.get(HEADER_ROUTE_DEVICE_PROOF);
        let admission = if kind == RouteKind::Native {
            let token = self.manager.ensure_active(generation)?;
            if self.legacy_native() {
                serde_json::json!({"ticket":ticket, "accessToken":token})
            } else {
                let proof = proof.ok_or_else(denied)?;
                serde_json::json!({"ticket":ticket, "accessToken":token, "deviceProof":proof})
            }
        } else {
            let proof = proof.ok_or_else(denied)?;
            let session = request
                .headers
                .get(HEADER_ROUTE_SESSION_TOKEN)
                .ok_or_else(denied)?;
            serde_json::json!({"ticket":ticket, "routeSession":session, "deviceProof":proof})
        }
        .to_string();
        if admission.len() > 8192 {
            return Err(RouteError::new(
                RouteFailureKind::OperationNotAllowed,
                "Invalid desktop admission.",
            )
            .with_api_code(ErrorCode::InvalidRequest));
        }
        Ok(admission)
    }
}
