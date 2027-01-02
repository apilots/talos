//! Product dispatch and request signing shared by reads, subscriptions and writes.

use std::collections::BTreeMap;

use reqwest::Method;
use talos_types::computer_routes::{RouteFailureKind, RouteKind, RouteOperation};
use tokio::time::Instant;

use super::super::selection::{remaining_budget, ComputerConnectionManager, SelectedRoute};
use super::super::transport::{
    is_route_draining_header, validate_request_credentials, RemoteHttpRequest, RemoteHttpResponse,
    RemoteTransportRole, RequestProofInput, RouteError, HEADER_COMPUTER_TARGET,
    HEADER_DEVICE_KEY_ID, HEADER_NEGOTIATED_NATIVE_FALLBACK, HEADER_ROUTE_DEVICE_PROOF,
    HEADER_ROUTE_SESSION_TOKEN,
};
use super::SessionRead;

impl ComputerConnectionManager {
    /// Send one operation to the selected Computer. The caller supplies a relative
    /// Gateway path and exact serialized bytes. Never retry ambiguous writes.
    pub async fn execute_product(
        &self,
        method: Method,
        path_and_query: &str,
        body: Option<Vec<u8>>,
        content_type: Option<&str>,
        range: Option<&str>,
    ) -> Result<RemoteHttpResponse, RouteError> {
        if matches!(method, Method::GET | Method::HEAD) && body.is_some() {
            return Err(RouteError::new(
                RouteFailureKind::OperationNotAllowed,
                "Unsupported Gateway request.",
            ));
        }
        self.send_product_with(
            path_and_query,
            ProductPayload {
                method,
                body: body.as_deref(),
                content_type,
                range,
            },
            ProductScope::Computer,
            |request, _, _, route| {
                let route = route.clone();
                async move {
                    let response = self.transport.send_json(request).await?;
                    self.observe_alternate_http_response(
                        &route,
                        response.status,
                        is_route_draining_header(&response.headers),
                    );
                    Ok(response)
                }
            },
        )
        .await
    }

    /// Keep selection, signing and recovery identical for buffered and streaming
    /// clients. The callback reports transport failures before API error mapping.
    pub(crate) async fn send_product_with<T, F, Fut>(
        &self,
        path_and_query: &str,
        payload: ProductPayload<'_>,
        scope: ProductScope<'_>,
        mut send: F,
    ) -> Result<T, RouteError>
    where
        F: FnMut(RemoteHttpRequest, u64, RouteKind, &SelectedRoute) -> Fut,
        Fut: std::future::Future<Output = Result<T, RouteError>>,
    {
        if !path_and_query.starts_with("/v1/")
            || path_and_query.contains(['#', '\\', '\r', '\n'])
            || !matches!(
                payload.method,
                Method::GET
                    | Method::HEAD
                    | Method::POST
                    | Method::PATCH
                    | Method::DELETE
                    | Method::PUT
            )
        {
            return Err(RouteError::new(
                RouteFailureKind::OperationNotAllowed,
                "Unsupported Gateway request.",
            ));
        }
        let deadline = Instant::now() + self.operation_timeout();
        let (operation, target) = match &scope {
            ProductScope::Session(read) => (read.operation, read.session_id),
            _ => (
                RouteOperation::ComputerRequest,
                talos_types::COMPUTER_REQUEST_TARGET,
            ),
        };
        let mut route = match scope {
            ProductScope::Desktop(issuer) => {
                self.refresh_network_state();
                if let SelectedRoute::Alternate(session) = issuer {
                    self.ensure_active(session.lifecycle_generation)?;
                    if (session.route_kind == RouteKind::Direct
                        && self.network_generation() != session.network_generation)
                        || session.expires_at <= self.now_secs()
                        || session.monotonic_expires_at <= Instant::now()
                    {
                        return Err(RouteError::new(
                            RouteFailureKind::AccessRevoked,
                            "Desktop route expired.",
                        ));
                    }
                    if session.route_kind != RouteKind::Direct || self.network_changes_observable()
                    {
                        let state = self.state.lock().expect("manager state");
                        if !state.session_cache.values().any(|cached| {
                            cached.route_session_id == session.route_session_id
                                && cached.session_token == session.session_token
                        }) {
                            return Err(RouteError::new(
                                RouteFailureKind::AccessRevoked,
                                "Desktop route expired.",
                            ));
                        }
                    }
                }
                issuer.clone()
            }
            _ => self.select_route(operation, target, deadline).await?,
        };
        let build_url = |origin: &str| {
            let url = format!("{}{path_and_query}", origin.trim_end_matches('/'));
            let parsed = reqwest::Url::parse(&url).map_err(|_| {
                RouteError::new(
                    RouteFailureKind::OriginOrPeerMismatch,
                    "Invalid product URL.",
                )
            })?;
            if parsed.as_str() != url
                || parsed
                    .path()
                    .split('/')
                    .any(|part| part == "." || part == "..")
            {
                return Err(RouteError::new(
                    RouteFailureKind::OperationNotAllowed,
                    "Ambiguous product URL.",
                ));
            }
            Ok(url)
        };
        // Desktop signs its ticket as a logical GET body. The ticket is
        // bound to its issuing route, even if no upgrade bytes were sent.
        let bound_ticket = payload.method == Method::GET && payload.body.is_some();
        loop {
            let (mut request, generation, kind) = self
                .build_product_request(&route, operation, target, &build_url, deadline, &payload)
                .await?;
            request.timeout = remaining_budget(deadline)?;
            let result = send(request, generation, kind, &route).await;
            self.ensure_active(generation)?;
            let (SelectedRoute::Alternate(session), Err(error)) = (&route, &result) else {
                return result;
            };
            if error.is_route_draining() {
                self.invalidate_stale_alternate_session(session, true);
                return result;
            }
            // A response timeout does not establish that a write was unsent.
            if kind != RouteKind::Direct
                || !matches!(
                    error.kind,
                    RouteFailureKind::TransportLostBeforeDispatch
                        | RouteFailureKind::ConnectionRefused
                        | RouteFailureKind::NoLocalRoute
                )
            {
                return result;
            }
            self.invalidate_direct_binding(session);
            if bound_ticket {
                return result;
            }
            route = self
                .select_public_route_only(operation, target, deadline)
                .await?;
        }
    }

    async fn build_product_request<F>(
        &self,
        route: &SelectedRoute,
        operation: RouteOperation,
        target_session_id: &str,
        build_url: &F,
        deadline: Instant,
        payload: &ProductPayload<'_>,
    ) -> Result<(RemoteHttpRequest, u64, RouteKind), RouteError>
    where
        F: Fn(&str) -> Result<String, RouteError>,
    {
        let timeout = remaining_budget(deadline)?;
        let mut headers = BTreeMap::new();
        if let Some(value) = payload.content_type {
            headers.insert("content-type".into(), value.into());
        }
        if let Some(value) = payload.range {
            headers.insert("range".into(), value.into());
        }
        match route {
            SelectedRoute::Native {
                control_origin,
                computer_id,
                cloud_token,
                fallback_marker,
                device_key_id,
                lifecycle_generation,
            } => {
                self.ensure_active(*lifecycle_generation)?;
                let base = control_origin.as_str().trim_end_matches('/');
                let url = build_url(base)?;
                if !url.starts_with(base) {
                    return Err(RouteError::new(
                        RouteFailureKind::OriginOrPeerMismatch,
                        "Native product request must target the fixed Control origin.",
                    )
                    .with_route_kind(RouteKind::Native));
                }
                headers.insert("authorization".into(), format!("Bearer {cloud_token}"));
                headers.insert(HEADER_COMPUTER_TARGET.into(), computer_id.clone());
                if let Some(marker) = fallback_marker {
                    headers.insert(HEADER_NEGOTIATED_NATIVE_FALLBACK.into(), (*marker).into());
                    if let Some(key_id) = device_key_id {
                        headers.insert(HEADER_DEVICE_KEY_ID.into(), key_id.clone());
                    }
                }
                // Legacy Native models this read as a JSON POST. On the restricted
                // ingress the session must instead be part of the signed path.
                let (method, url, body) = if operation == RouteOperation::SessionQueueRead {
                    headers.insert("content-type".into(), "application/json".into());
                    let body = serde_json::json!({"sessionId":target_session_id})
                        .to_string()
                        .into_bytes();
                    (
                        Method::POST,
                        format!("{base}/v1/message-queue/list"),
                        Some(body),
                    )
                } else {
                    (
                        payload.method.clone(),
                        url,
                        payload.body.map(<[u8]>::to_vec),
                    )
                };
                if let Some(key) = device_key_id {
                    let path = url.strip_prefix(base).ok_or_else(|| {
                        RouteError::new(
                            RouteFailureKind::OriginOrPeerMismatch,
                            "Invalid Native origin.",
                        )
                    })?;
                    let request_path = talos_types::computer_request_binding(
                        method.as_str(),
                        path,
                        body.as_deref().unwrap_or_default(),
                        headers
                            .get("content-type")
                            .map(String::as_str)
                            .unwrap_or_default(),
                        payload.range.unwrap_or_default(),
                    );
                    let proof = self
                        .platform
                        .sign_request_proof(&RequestProofInput {
                            method: method.to_string(),
                            origin: base.to_owned(),
                            request_path,
                            url: url.clone(),
                            route_session_id: String::new(),
                            device_key_id: key.clone(),
                            computer_id: computer_id.clone(),
                            route_id: String::new(),
                            route_kind: RouteKind::Native,
                            operation,
                            target_session_id: target_session_id.into(),
                        })
                        .await
                        .map_err(|kind| RouteError::new(kind, "Failed to sign Native request."))?;
                    self.ensure_active(*lifecycle_generation)?;
                    headers.insert(HEADER_ROUTE_DEVICE_PROOF.into(), proof);
                }
                let req = RemoteHttpRequest {
                    role: RemoteTransportRole::NativeProduct,
                    method,
                    url,
                    headers,
                    body,
                    timeout,
                };
                validate_request_credentials(&req, Some(cloud_token))?;
                Ok((req, *lifecycle_generation, RouteKind::Native))
            }
            SelectedRoute::Alternate(session) => {
                let _ = self.ensure_active(session.lifecycle_generation)?;
                if session.route_kind == RouteKind::Direct {
                    self.refresh_network_state();
                }
                if session.route_kind == RouteKind::Direct
                    && self.network_generation() != session.network_generation
                {
                    return Err(RouteError::new(
                        RouteFailureKind::TransportLostBeforeDispatch,
                        "Network changed before Direct request dispatch.",
                    )
                    .with_route_kind(RouteKind::Direct));
                }
                let url = build_url(&session.origin)?;
                let parsed = reqwest::Url::parse(&url).map_err(|_| {
                    RouteError::new(
                        RouteFailureKind::OriginOrPeerMismatch,
                        "Invalid alternate route request URL.",
                    )
                    .with_route_kind(session.route_kind)
                })?;
                let request_path = match parsed.query() {
                    Some(q) => format!("{}?{q}", parsed.path()),
                    None => parsed.path().to_string(),
                };
                let request_path = if operation == RouteOperation::ComputerRequest {
                    headers.insert("x-talos-route-operation".into(), "computerRequest".into());
                    talos_types::computer_request_binding(
                        payload.method.as_str(),
                        &request_path,
                        payload.body.unwrap_or_default(),
                        payload.content_type.unwrap_or_default(),
                        payload.range.unwrap_or_default(),
                    )
                } else {
                    request_path
                };
                let proof = self
                    .platform
                    .sign_request_proof(&RequestProofInput {
                        method: payload.method.to_string(),
                        origin: session.origin.clone(),
                        request_path,
                        url: url.clone(),
                        route_session_id: session.route_session_id.clone(),
                        device_key_id: session.device_key_id.clone(),
                        computer_id: self.scope().computer_id.clone(),
                        route_id: session.route_id.clone(),
                        route_kind: session.route_kind,
                        operation,
                        target_session_id: target_session_id.to_string(),
                    })
                    .await
                    .map_err(|kind| {
                        RouteError::new(kind, "Failed to sign per-request device proof.")
                            .with_route_kind(session.route_kind)
                    })?;
                // Recheck account, Direct network generation, and session expiry after async signing
                // and before dispatch so stale credentials can never be transmitted.
                let cloud_token = self.ensure_active(session.lifecycle_generation)?;
                if session.route_kind == RouteKind::Direct {
                    self.refresh_network_state();
                }
                if session.route_kind == RouteKind::Direct
                    && self.network_generation() != session.network_generation
                {
                    return Err(RouteError::new(
                        RouteFailureKind::TransportLostBeforeDispatch,
                        "Network changed after signing Direct request proof.",
                    )
                    .with_route_kind(RouteKind::Direct));
                }
                if session.expires_at <= self.now_secs()
                    || session.monotonic_expires_at <= Instant::now()
                {
                    return Err(RouteError::new(
                        RouteFailureKind::FreshnessExpired,
                        "Route session expired before request dispatch.",
                    )
                    .with_route_kind(session.route_kind));
                }
                headers.insert(
                    HEADER_ROUTE_SESSION_TOKEN.into(),
                    session.session_token.clone(),
                );
                headers.insert(HEADER_ROUTE_DEVICE_PROOF.into(), proof);
                let req = RemoteHttpRequest {
                    role: RemoteTransportRole::AlternateProduct {
                        route_kind: session.route_kind,
                    },
                    method: payload.method.clone(),
                    url,
                    headers,
                    body: payload.body.map(<[u8]>::to_vec),
                    timeout,
                };
                validate_request_credentials(&req, Some(&cloud_token))?;
                Ok((req, session.lifecycle_generation, session.route_kind))
            }
        }
    }
}

pub(crate) struct ProductPayload<'a> {
    pub method: Method,
    pub body: Option<&'a [u8]>,
    pub content_type: Option<&'a str>,
    pub range: Option<&'a str>,
}

pub(crate) enum ProductScope<'a> {
    Computer,
    Session(SessionRead<'a>),
    Desktop(&'a SelectedRoute),
}
