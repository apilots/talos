//! Adapt typed Gateway HTTP requests after serialization. Control requests stay
//! on the fixed account origin and never enter the product selector.
use std::sync::Arc;

use reqwest::{header, Method, Request, Response, Url};
use serde_json::Value;
use talos_app_protocol::requests::ClientRequestParams;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::computer_routes::{RouteFailureKind, RouteKind};

use super::{AppServerClient, ComputerHttpTransport, HttpAuthMode, APP_SERVER_REQUEST_TIMEOUT};
use crate::computer_routes::{
    validate_control_origin, ComputerConnectionManager, ComputerRouteConfig, EnrolledDevice,
    RemoteHttpRequest, ReqwestRouteTransport, RouteError, HEADER_ROUTE_DEVICE_PROOF,
    HEADER_ROUTE_SESSION_TOKEN,
};

pub(super) struct RoutedComputer {
    manager: ComputerConnectionManager,
    transport: Arc<ReqwestRouteTransport>,
}

impl AppServerClient {
    /// Bind an explicitly enrolled device. An unadvertised or incompatible
    /// deployment cannot silently downgrade this client to unsigned Native.
    pub fn connect_computer_routes(
        mut config: ComputerRouteConfig,
        device: Arc<EnrolledDevice>,
        transport: Arc<ReqwestRouteTransport>,
    ) -> TalosResult<Self> {
        device
            .verify_scope(&config.computer_id, &config.device_key_id)
            .map_err(|_| TalosError::authorization_denied())?;
        config.negotiation_policy.allow_legacy_native = false;
        config.negotiation_policy.allow_standalone = false;
        let origin = validate_control_origin(&config.control_origin)?;
        let token = config.access_token.clone();
        let computer = config.computer_id.clone();
        let manager = ComputerConnectionManager::new(config, transport.clone(), device)?;
        Ok(Self::from_http(ComputerHttpTransport {
            client: transport.control_client(),
            routes: Some(Arc::new(RoutedComputer { manager, transport })),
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
        http.send_params(params).await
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
                    routes.manager.on_logout();
                }
                tasks.abort();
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
            routes.manager.on_network_change();
        }
    }
}

impl ComputerHttpTransport {
    pub(super) fn invalidate_routes(&self) {
        if let Some(routes) = &self.routes {
            routes.manager.on_logout();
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
}

impl StreamFence {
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
    fn stream_fence(self: &Arc<Self>) -> StreamFence {
        StreamFence {
            lifecycle: Some(self.manager.subscribe_lifecycle()),
            network: Some(self.manager.subscribe_network()),
            _owner: Some(self.clone()),
        }
    }

    pub(super) async fn send(self: &Arc<Self>, original: Request) -> TalosResult<Response> {
        let fence = self.stream_fence();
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
                original.method().clone(),
                &target(original.url()),
                bytes,
                text_header(&original, header::CONTENT_TYPE)?,
                text_header(&original, header::RANGE)?,
                |mut request, generation, kind| {
                    let mut fence = fence.clone();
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
                        if kind != RouteKind::Direct {
                            fence.network = None;
                        }
                        let mut response = self
                            .dispatch(request, generation, timeout, None, &mut fence)
                            .await?;
                        if events {
                            response.extensions_mut().insert(fence);
                        }
                        Ok(response)
                    }
                },
            )
            .await?;
        Ok(response)
    }

    async fn dispatch(
        &self,
        request: RemoteHttpRequest,
        generation: u64,
        timeout: Option<std::time::Duration>,
        upgrade: Option<&str>,
        fence: &mut StreamFence,
    ) -> Result<Response, RouteError> {
        self.manager.ensure_active(generation)?;
        if !request.headers.contains_key(HEADER_ROUTE_DEVICE_PROOF) {
            return Err(RouteError::new(
                RouteFailureKind::AccessDenied,
                "Missing device proof.",
            ));
        }
        let budget = timeout.unwrap_or(request.timeout);
        fence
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
            })?
    }

    pub(super) async fn upgrade(
        self: &Arc<Self>,
        url: &Url,
        key: &str,
        ticket: &str,
    ) -> TalosResult<(Response, String, StreamFence)> {
        let fence = self.stream_fence();
        let result = self
            .manager
            .send_product_with(
                Method::GET,
                &target(url),
                Some(ticket.as_bytes()),
                None,
                None,
                |request, generation, kind| {
                    let mut fence = fence.clone();
                    async move {
                        let admission =
                            self.desktop_admission(&request, generation, kind, ticket)?;
                        if kind != RouteKind::Direct {
                            fence.network = None;
                        }
                        let response = self
                            .dispatch(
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
        let proof = request
            .headers
            .get(HEADER_ROUTE_DEVICE_PROOF)
            .ok_or_else(denied)?;
        let admission = if kind == RouteKind::Native {
            let token = self.manager.ensure_active(generation)?;
            serde_json::json!({"ticket":ticket, "accessToken":token, "deviceProof":proof})
        } else {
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
