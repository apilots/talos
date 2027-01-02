//! Control plane discovery, negotiation pinning, readiness, resolve, demand,
//! grant issuance, and restricted Host challenge/session wire helpers.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use reqwest::Method;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use talos_error::ErrorCode;
use talos_types::computer_routes::{
    negotiate_computer_routes, validate_https_origin, AcquireRouteDemandRequest,
    AcquireRouteDemandResponse, ClientNegotiationPolicy, ComputerRouteCapabilities,
    CreateRouteSessionRequest, CreateRouteSessionResponse, IssueRouteGrantRequest,
    IssueRouteGrantResponse, NegotiatedRouteMode, ReleaseRouteDemandResponse,
    ResolveComputerRouteRequest, ResolveComputerRouteResponse, RouteFailureKind, RouteKind,
    RouteReadinessRequest, RouteReadinessResponse, RouteSessionChallengeRequest,
    RouteSessionChallengeResponse, PATH_CLIENT_ROUTE_READINESS, PATH_ROUTE_SESSIONS,
    PATH_ROUTE_SESSION_CHALLENGE,
};
use talos_types::ApiResponse;

use super::transport::{
    is_route_draining_header, parse_retry_after_ms, status_to_failure_kind,
    validate_request_credentials, RemoteHttpRequest, RemoteHttpResponse, RemoteRouteTransport,
    RemoteTransportRole, RouteError, HEADER_DEVICE_KEY_ID, SYSTEM_TOKEN_PREFIX,
};

/// Wire shape of `GET /v1/capabilities` data payload.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredCapabilities {
    pub relay: bool,
    #[serde(default)]
    pub session_artifacts: bool,
    #[serde(default)]
    pub swarm: bool,
    #[serde(default)]
    pub computer_routes: Option<ComputerRouteCapabilities>,
}

/// Validates and normalizes a fixed Control HTTPS origin (or loopback HTTP for local dev/tests).
pub fn validate_control_origin(origin: &str) -> Result<reqwest::Url, RouteError> {
    let url = crate::GatewayClientConfig::parse_origin(origin).map_err(|_| {
        RouteError::new(
            RouteFailureKind::OriginOrPeerMismatch,
            "Connections Control origin must be a valid secure origin.",
        )
    })?;
    Ok(url)
}

/// Rejects empty, malformed, or local-system (`talos_sys_`) credentials before any network call.
pub fn validate_cloud_access_token(token: &str) -> Result<(), RouteError> {
    if token.trim().is_empty() || reqwest::header::HeaderValue::from_str(token).is_err() {
        return Err(RouteError::new(
            RouteFailureKind::Unauthenticated,
            "Remote Connections access requires a valid user access token.",
        ));
    }
    if token.starts_with(SYSTEM_TOKEN_PREFIX) || token.contains(SYSTEM_TOKEN_PREFIX) {
        return Err(RouteError::new(
            RouteFailureKind::AccessDenied,
            "Local system credentials must never be forwarded to Connections or remote Hosts.",
        ));
    }
    Ok(())
}

/// Low-level typed client for Control plane and restricted Host handshake calls.
#[derive(Clone)]
pub(crate) struct RouteControlClient {
    pub(crate) automatic_device: Option<Arc<super::EnrolledDevice>>,
    platform: Arc<dyn super::transport::RemotePlatformAdapter>,
    control_origin: reqwest::Url,
    transport: Arc<dyn RemoteRouteTransport>,
    control_timeout: Duration,
}

impl RouteControlClient {
    pub(crate) fn new(
        control_origin: reqwest::Url,
        transport: Arc<dyn RemoteRouteTransport>,
        control_timeout: Duration,
        platform: Arc<dyn super::transport::RemotePlatformAdapter>,
    ) -> Self {
        Self {
            automatic_device: None,
            platform,
            control_origin,
            transport,
            control_timeout,
        }
    }

    pub(crate) fn control_origin(&self) -> &reqwest::Url {
        &self.control_origin
    }

    /// `GET /v1/capabilities` without bearer credentials.
    /// Enforces negotiation policy and pins `RouteAware` deployments against downgrade.
    pub(crate) async fn discover_capabilities(
        &self,
        policy: &ClientNegotiationPolicy,
        pinned: Option<&NegotiatedRouteMode>,
        timeout: Duration,
    ) -> Result<NegotiatedRouteMode, RouteError> {
        let url = join_control_path(&self.control_origin, &["v1", "capabilities"])?;
        let request = RemoteHttpRequest {
            role: RemoteTransportRole::Discovery,
            method: Method::GET,
            url,
            headers: BTreeMap::new(),
            body: None,
            timeout: timeout.min(self.control_timeout),
        };
        validate_request_credentials(&request, None)?;
        let response = self.transport.send_json(request).await?;
        let caps: DiscoveredCapabilities =
            decode_envelope(&response, RouteFailureKind::MalformedDiscovery, None)?;
        let negotiated =
            negotiate_computer_routes(caps.relay, caps.computer_routes.as_ref(), policy)?;
        if let Some(previous) = pinned {
            enforce_pinned_mode(previous, &negotiated)?;
        }
        Ok(negotiated)
    }

    /// `POST /v1/connections/route-readiness` — policy-filtered directory readiness.
    /// Never provisions Tunnels or returns private endpoints.
    pub(crate) async fn route_readiness(
        &self,
        cloud_token: &str,
        request: &RouteReadinessRequest,
        timeout: Duration,
    ) -> Result<RouteReadinessResponse, RouteError> {
        validate_cloud_access_token(cloud_token)?;
        request.validate()?;
        let url = join_control_raw(&self.control_origin, PATH_CLIENT_ROUTE_READINESS)?;
        let response: RouteReadinessResponse = self
            .post_control_json(
                cloud_token,
                url,
                request,
                timeout,
                RouteFailureKind::MalformedDiscovery,
            )
            .await?;
        response.validate()?;
        Ok(response)
    }

    /// `POST /v1/computers/{id}/resolve` — resolve configured public state and optional Direct candidate.
    pub(crate) async fn resolve_computer_route(
        &self,
        cloud_token: &str,
        computer_id: &str,
        request: &ResolveComputerRouteRequest,
        timeout: Duration,
    ) -> Result<ResolveComputerRouteResponse, RouteError> {
        validate_cloud_access_token(cloud_token)?;
        request.validate()?;
        let url = join_control_path(
            &self.control_origin,
            &["v1", "computers", computer_id, "resolve"],
        )?;
        let malformed = || {
            RouteError::new(
                RouteFailureKind::MalformedDiscovery,
                "Malformed Computer resolution.",
            )
        };
        let raw = if self.automatic_device.is_some() {
            let body = serde_json::to_vec(request).map_err(|_| malformed())?;
            self.signed_control(
                cloud_token,
                computer_id,
                &request.device_key_id,
                url,
                Some(body),
                timeout,
            )
            .await?
        } else {
            self.post_control_raw(cloud_token, url, request, timeout)
                .await?
        };
        let mut data: serde_json::Value =
            decode_envelope(&raw, RouteFailureKind::MalformedDiscovery, None)?;
        let key = data
            .as_object_mut()
            .ok_or_else(malformed)?
            .remove("hostVerificationKey")
            .map(serde_json::from_value::<Option<String>>)
            .transpose()
            .map_err(|_| malformed())?
            .flatten();
        let response: ResolveComputerRouteResponse =
            serde_json::from_value(data).map_err(|_| malformed())?;
        response.validate()?;
        if response.computer_id != computer_id {
            return Err(RouteError::new(
                RouteFailureKind::OriginOrPeerMismatch,
                "Resolved Computer identity does not match the requested target.",
            ));
        }
        if let Some(device) = &self.automatic_device {
            device
                .accept_resolution(&response, key.as_deref())
                .map_err(|kind| RouteError::new(kind, "Invalid Control Host verification key."))?;
        }
        Ok(response)
    }

    /// `POST /v1/computers/{id}/demand` — acquire bounded Tunnel activation demand.
    pub(crate) async fn acquire_demand(
        &self,
        cloud_token: &str,
        computer_id: &str,
        request: &AcquireRouteDemandRequest,
        now_secs: impl FnOnce() -> i64,
        timeout: Duration,
    ) -> Result<AcquireRouteDemandResponse, RouteError> {
        validate_cloud_access_token(cloud_token)?;
        request.validate()?;
        let url = join_control_path(
            &self.control_origin,
            &["v1", "computers", computer_id, "demand"],
        )?;
        let payload = serde_json::to_vec(request).map_err(|_| {
            RouteError::new(
                RouteFailureKind::MalformedDiscovery,
                "Cannot encode activation request.",
            )
        })?;
        let response = self
            .signed_control(
                cloud_token,
                computer_id,
                &request.device_key_id,
                url,
                Some(payload),
                timeout,
            )
            .await?;
        let response: AcquireRouteDemandResponse =
            decode_envelope(&response, RouteFailureKind::LeaseUnavailableOrExpired, None)?;
        // The reservation starts on the server, after the request left this client.
        response.validate(now_secs())?;
        if response.computer_id != computer_id {
            return Err(RouteError::new(
                RouteFailureKind::MalformedDiscovery,
                "Invalid demand activation response from Connections Control.",
            ));
        }
        Ok(response)
    }

    /// `DELETE /v1/computers/{id}/demand/{demandId}` — idempotently release this caller's activation handle.
    pub(crate) async fn release_demand(
        &self,
        cloud_token: &str,
        computer_id: &str,
        demand_id: &str,
        device_key_id: &str,
        timeout: Duration,
    ) -> Result<ReleaseRouteDemandResponse, RouteError> {
        validate_cloud_access_token(cloud_token)?;
        if demand_id.trim().is_empty() || device_key_id.trim().is_empty() {
            return Err(RouteError::new(
                RouteFailureKind::MalformedDiscovery,
                "Demand ID and device key ID must not be empty.",
            ));
        }
        let url = join_control_path(
            &self.control_origin,
            &["v1", "computers", computer_id, "demand", demand_id],
        )?;
        let response = self
            .signed_control(cloud_token, computer_id, device_key_id, url, None, timeout)
            .await?;
        decode_envelope(&response, RouteFailureKind::LeaseUnavailableOrExpired, None)
    }

    async fn signed_control(
        &self,
        cloud_token: &str,
        computer_id: &str,
        key: &str,
        url: String,
        body: Option<Vec<u8>>,
        timeout: Duration,
    ) -> Result<RemoteHttpResponse, RouteError> {
        use super::transport::{RequestProofInput, HEADER_ROUTE_DEVICE_PROOF};
        let mut headers = BTreeMap::new();
        headers.insert("authorization".into(), format!("Bearer {cloud_token}"));
        headers.insert(HEADER_DEVICE_KEY_ID.into(), key.to_owned());
        let (method, mime) = if body.is_some() {
            headers.insert("content-type".into(), "application/json".into());
            (Method::POST, "application/json")
        } else {
            (Method::DELETE, "")
        };
        let origin = self.control_origin.origin().ascii_serialization();
        let path = url.strip_prefix(&origin).ok_or_else(|| {
            RouteError::new(
                RouteFailureKind::OriginOrPeerMismatch,
                "Unexpected Control origin.",
            )
        })?;
        let binding = if method == Method::POST && path.ends_with("/resolve") {
            format!(
                "talos.device-access.v1.{}",
                super::proof::sha256_base64url(cloud_token.as_bytes())
            )
        } else {
            talos_types::computer_request_binding(
                method.as_str(),
                path,
                body.as_deref().unwrap_or_default(),
                mime,
                "",
            )
        };
        // The Control origin uses the same single-operation device signature as the Native edge.
        let proof = self
            .platform
            .sign_request_proof(&RequestProofInput {
                method: method.to_string(),
                origin,
                request_path: binding,
                url: url.clone(),
                route_session_id: String::new(),
                device_key_id: key.into(),
                computer_id: computer_id.into(),
                route_id: String::new(),
                route_kind: RouteKind::Native,
                operation: talos_types::RouteOperation::ComputerRequest,
                target_session_id: "@computer".into(),
            })
            .await
            .map_err(|kind| RouteError::new(kind, "Cannot sign Control request."))?;
        headers.insert(HEADER_ROUTE_DEVICE_PROOF.into(), proof);
        let request = RemoteHttpRequest {
            role: RemoteTransportRole::Control,
            method,
            url,
            headers,
            body,
            timeout: timeout.min(self.control_timeout),
        };
        validate_request_credentials(&request, Some(cloud_token))?;
        self.transport.send_json(request).await
    }

    /// `POST /v1/computers/{id}/grants` — issue a single-use alternate-route grant.
    /// Recognizes typed HTTP 503 pre-dispatch drain conflict (`x-talos-route-draining: 1`)
    /// on Cloudflare Tunnel grants only; fails closed on auth and ordinary errors.
    pub(crate) async fn issue_grant(
        &self,
        cloud_token: &str,
        computer_id: &str,
        request: &IssueRouteGrantRequest,
        timeout: Duration,
    ) -> Result<IssueRouteGrantResponse, RouteError> {
        validate_cloud_access_token(cloud_token)?;
        request.validate()?;
        let url = join_control_path(
            &self.control_origin,
            &["v1", "computers", computer_id, "grants"],
        )?;
        let raw_response = self
            .post_control_raw(cloud_token, url, request, timeout)
            .await?;
        let response: IssueRouteGrantResponse = match decode_envelope(
            &raw_response,
            RouteFailureKind::GrantInvalidOrConsumed,
            Some(request.kind),
        ) {
            Ok(grant) => grant,
            Err(mut err) => {
                if raw_response.status == 503
                    && request.kind == RouteKind::Tunnel
                    && is_route_draining_header(&raw_response.headers)
                    && is_eligible_grant_drain_conflict(&err)
                {
                    err.kind = RouteFailureKind::LeaseUnavailableOrExpired;
                    err = err.with_route_draining();
                    if let Some(retry_ms) = parse_retry_after_ms(&raw_response.headers) {
                        err = err.with_retry_after_ms(retry_ms);
                    }
                }
                return Err(err);
            }
        };
        response.validate()?;
        if response.route_id != request.route_id
            || response.route_kind != request.kind
            || response.authority_epoch != request.authority_epoch
        {
            return Err(RouteError::new(
                RouteFailureKind::GrantInvalidOrConsumed,
                "Grant response failed binding or authorityEpoch validation.",
            )
            .with_route_kind(request.kind));
        }
        Ok(response)
    }

    /// `POST /v1/route-sessions/challenge` at the validated Direct or Tunnel origin.
    /// Strictly credential-free (no Cloud bearer, no cookies, no `x-talos-computer`).
    pub(crate) async fn send_host_challenge(
        &self,
        origin: &str,
        route_kind: RouteKind,
        request: &RouteSessionChallengeRequest,
        timeout: Duration,
    ) -> Result<RouteSessionChallengeResponse, RouteError> {
        validate_https_origin(origin, route_kind)?;
        request.validate(route_kind)?;
        let url = format!("{origin}{PATH_ROUTE_SESSION_CHALLENGE}");
        let body = serde_json::to_vec(request).map_err(|error| {
            RouteError::new(
                RouteFailureKind::MalformedDiscovery,
                format!("Failed to serialize challenge request: {error}"),
            )
            .with_route_kind(route_kind)
        })?;
        let mut headers = BTreeMap::new();
        headers.insert("content-type".into(), "application/json".into());
        let http_request = RemoteHttpRequest {
            role: RemoteTransportRole::AlternateChallenge { route_kind },
            method: Method::POST,
            url,
            headers,
            body: Some(body),
            timeout,
        };
        validate_request_credentials(&http_request, None)?;
        let response = self.transport.send_json(http_request).await?;
        decode_envelope(
            &response,
            RouteFailureKind::HostProofInvalid,
            Some(route_kind),
        )
    }

    /// `POST /v1/route-sessions` at the validated Direct or Tunnel origin.
    /// Carries challenge ID, single-use grant, and device proof only — never Cloud bearer.
    pub(crate) async fn create_route_session(
        &self,
        origin: &str,
        route_kind: RouteKind,
        cloud_token: &str,
        request: &CreateRouteSessionRequest,
        timeout: Duration,
    ) -> Result<CreateRouteSessionResponse, RouteError> {
        validate_https_origin(origin, route_kind)?;
        request.validate()?;
        let url = format!("{origin}{PATH_ROUTE_SESSIONS}");
        let body = serde_json::to_vec(request).map_err(|error| {
            RouteError::new(
                RouteFailureKind::MalformedDiscovery,
                format!("Failed to serialize route session request: {error}"),
            )
            .with_route_kind(route_kind)
        })?;
        let mut headers = BTreeMap::new();
        headers.insert("content-type".into(), "application/json".into());
        let http_request = RemoteHttpRequest {
            role: RemoteTransportRole::AlternateSessionCreate { route_kind },
            method: Method::POST,
            url,
            headers,
            body: Some(body),
            timeout,
        };
        validate_request_credentials(&http_request, Some(cloud_token))?;
        let response = self.transport.send_json(http_request).await?;
        let created: CreateRouteSessionResponse = decode_envelope(
            &response,
            RouteFailureKind::GrantInvalidOrConsumed,
            Some(route_kind),
        )?;
        if created.route_session_id.trim().is_empty()
            || created.session_token.trim().is_empty()
            || created.decision_id.trim().is_empty()
            || created.route_kind != route_kind
            || created.allowed_operations.is_empty()
        {
            return Err(RouteError::new(
                RouteFailureKind::GrantInvalidOrConsumed,
                "Route session response failed binding validation.",
            )
            .with_route_kind(route_kind));
        }
        Ok(created)
    }

    async fn post_control_raw<Req: Serialize>(
        &self,
        cloud_token: &str,
        url: String,
        body: &Req,
        timeout: Duration,
    ) -> Result<RemoteHttpResponse, RouteError> {
        let encoded = serde_json::to_vec(body).map_err(|error| {
            RouteError::new(
                RouteFailureKind::MalformedDiscovery,
                format!("Failed to serialize control request: {error}"),
            )
        })?;
        let mut headers = BTreeMap::new();
        headers.insert("authorization".into(), format!("Bearer {cloud_token}"));
        headers.insert("content-type".into(), "application/json".into());
        if url.ends_with(PATH_CLIENT_ROUTE_READINESS) {
            headers.insert(
                talos_types::computer_routes::HEADER_SESSION_READS.into(),
                talos_types::computer_routes::SESSION_READS_VERSION.into(),
            );
        }
        let request = RemoteHttpRequest {
            role: RemoteTransportRole::Control,
            method: Method::POST,
            url,
            headers,
            body: Some(encoded),
            timeout: timeout.min(self.control_timeout),
        };
        validate_request_credentials(&request, Some(cloud_token))?;
        self.transport.send_json(request).await
    }

    async fn post_control_json<Req: Serialize, Resp: DeserializeOwned>(
        &self,
        cloud_token: &str,
        url: String,
        body: &Req,
        timeout: Duration,
        fallback_kind: RouteFailureKind,
    ) -> Result<Resp, RouteError> {
        let response = self
            .post_control_raw(cloud_token, url, body, timeout)
            .await?;
        decode_envelope(&response, fallback_kind, None)
    }
}

fn is_eligible_grant_drain_conflict(err: &RouteError) -> bool {
    let api_code_ok = matches!(err.api_code, None | Some(ErrorCode::ServiceUnavailable));
    api_code_ok
        && !matches!(
            err.kind,
            RouteFailureKind::Unauthenticated
                | RouteFailureKind::AccessDenied
                | RouteFailureKind::AccessRevoked
                | RouteFailureKind::StaleAuthorityEpoch
                | RouteFailureKind::FreshnessExpired
                | RouteFailureKind::OperationNotAllowed
                | RouteFailureKind::RedirectRejected
                | RouteFailureKind::ConflictingRouteMode
        )
}

fn enforce_pinned_mode(
    pinned: &NegotiatedRouteMode,
    current: &NegotiatedRouteMode,
) -> Result<(), RouteError> {
    match (pinned, current) {
        (
            NegotiatedRouteMode::RouteAware {
                public_forwarder: pinned_provider,
                ..
            },
            NegotiatedRouteMode::RouteAware {
                public_forwarder: current_provider,
                ..
            },
        ) => {
            if pinned_provider != current_provider {
                return Err(RouteError::new(
                    RouteFailureKind::ConflictingRouteMode,
                    "Deployment public forwarder changed unexpectedly after negotiation.",
                ));
            }
            Ok(())
        }
        (NegotiatedRouteMode::RouteAware { .. }, _) => Err(RouteError::new(
            RouteFailureKind::ConflictingRouteMode,
            "Connections deployment lost negotiated computerRoutes support after pinning.",
        )),
        _ => Ok(()),
    }
}

pub(crate) fn decode_envelope<T: DeserializeOwned>(
    response: &RemoteHttpResponse,
    fallback_kind: RouteFailureKind,
    route_kind: Option<RouteKind>,
) -> Result<T, RouteError> {
    if (300..400).contains(&response.status) {
        let mut err = RouteError::new(
            RouteFailureKind::RedirectRejected,
            format!("Rejected HTTP redirect status {}.", response.status),
        );
        if let Some(rk) = route_kind {
            err = err.with_route_kind(rk);
        }
        return Err(err);
    }

    if let Ok(api_resp) = serde_json::from_slice::<ApiResponse<serde_json::Value>>(&response.body) {
        match api_resp {
            ApiResponse::Success { data } => {
                if !(200..300).contains(&response.status) {
                    let kind = status_to_failure_kind(response.status, None, fallback_kind);
                    let mut err = RouteError::new(
                        kind,
                        format!("Unexpected non-success status {}.", response.status),
                    );
                    if let Some(rk) = route_kind {
                        err = err.with_route_kind(rk);
                    }
                    return Err(err);
                }
                return serde_json::from_value(data).map_err(|error| {
                    let mut err = RouteError::new(
                        RouteFailureKind::MalformedDiscovery,
                        format!("Malformed API response payload: {error}"),
                    );
                    if let Some(rk) = route_kind {
                        err = err.with_route_kind(rk);
                    }
                    err
                });
            }
            ApiResponse::Error { error } => {
                let kind =
                    classify_api_error(response.status, error.code, &error.message, fallback_kind);
                let mut err = RouteError::new(kind, error.message).with_api_code(error.code);
                if let Some(rk) = route_kind {
                    err = err.with_route_kind(rk);
                }
                return Err(err);
            }
        }
    }

    let kind = status_to_failure_kind(response.status, None, fallback_kind);
    let mut err = RouteError::new(
        kind,
        format!(
            "Malformed or non-JSON HTTP response (status {}).",
            response.status
        ),
    );
    if let Some(rk) = route_kind {
        err = err.with_route_kind(rk);
    }
    Err(err)
}

pub(crate) fn classify_api_error(
    status: u16,
    code: ErrorCode,
    message: &str,
    fallback: RouteFailureKind,
) -> RouteFailureKind {
    let lower = message.to_ascii_lowercase();
    if lower.contains("revoked") {
        return RouteFailureKind::AccessRevoked;
    }
    if lower.contains("epoch") {
        return RouteFailureKind::StaleAuthorityEpoch;
    }
    if lower.contains("freshness") {
        return RouteFailureKind::FreshnessExpired;
    }
    if lower.contains("grant")
        && (lower.contains("consumed") || lower.contains("invalid") || lower.contains("expired"))
    {
        return RouteFailureKind::GrantInvalidOrConsumed;
    }
    if lower.contains("operation")
        && (lower.contains("not allowed") || lower.contains("unsupported"))
    {
        return RouteFailureKind::OperationNotAllowed;
    }
    status_to_failure_kind(status, Some(code), fallback)
}

fn join_control_path(origin: &reqwest::Url, segments: &[&str]) -> Result<String, RouteError> {
    let mut url = origin.clone();
    {
        let mut path = url.path_segments_mut().map_err(|_| {
            RouteError::new(
                RouteFailureKind::OriginOrPeerMismatch,
                "Invalid Control origin URL.",
            )
        })?;
        path.pop_if_empty();
        for segment in segments {
            if segment.trim().is_empty() {
                return Err(RouteError::new(
                    RouteFailureKind::MalformedDiscovery,
                    "Control URL path segment must not be empty.",
                ));
            }
            path.push(segment);
        }
    }
    Ok(url.into())
}

fn join_control_raw(origin: &reqwest::Url, path: &str) -> Result<String, RouteError> {
    let trimmed = path.trim_start_matches('/');
    let segments: Vec<&str> = trimmed.split('/').collect();
    join_control_path(origin, &segments)
}
